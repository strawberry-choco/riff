//! The Fidelity pane report, driven through the real shell headless over the
//! mock runtime: Ready/Silent/Failed facts and wording, the monochrome
//! spectrogram and 120-bar loudness distribution, the states that follow the
//! selection and the explicit-open seam, the held inspection's replacement
//! and drop rules, Escape folding, and the removed-Track empty state.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::{MockRuntime, mock_runtime};
use crossbeam_channel::unbounded;
use nsh_core::Command;
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use riff_backend::app::FidelityCommand;
use riff_backend::app::events::BackendEvents;
use riff_backend::app::fidelity_inspect_service::FidelityInspectResult;
use riff_backend::app::preferences::Preferences;
use riff_backend::app::state::{LibrarySession, PlaybackSession};
use riff_backend::app::store::{
    AudioCodec, FidelityFacts, FidelityStatus, IntegrityOutcome, TrackFidelity,
};
use riff_backend::app::traits::{Spectrogram, TrackInspection};
use riff_backend::app::transport::ChannelTransport;
use riff_backend::app::views::SessionViews;
use riff_backend::domain::{PlaybackCommand, Track, TrackId, TrackMetadata};
use riff_gui_bridge::{UiModel, install};
use riff_gui_theme::palette::{Palette, spectrogram_ink};
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;
use riff_library::app::errors::LibraryError;
use riff_library::app::fidelity::FIDELITY_ANALYSIS_VERSION;

use crate::MutexExt;
use crate::mocks::{
    FakeTagEdits, MockLibraryQueryStore, MockPlaylistStore, MockSettingsStore, RecordingFidelity,
    ScriptedFidelityInspect,
};
use crate::nsh_bridge_tests::spawn_command_applier;
use crate::{bounds_of, id_text, probe_button, read_log, seed_button, text_of, wait_text};

const ALPHA: &str = "/music/probe/alpha.flac";
const BETA: &str = "/music/probe/beta.mp3";
const REMOVED: &str = "/music/probe/removed.wav";
const ARTIST: &str = "Probe Artist";
/// The loudness distribution's caption, now a tooltip on the chart rather
/// than a visible line.
const CAPTION: &str =
    "3 s short-term loudness, 100 ms grid; values below -60 LUFS in the first bin";
/// The calibration line, now the tooltip on the `Measurements` row.
const CALIBRATION: &str = "Finding thresholds were calibrated against a small corpus of synthetic reference files, which contains no real-world transcodes.";
/// The spectrogram legend's accessible label and tooltip.
const LEGEND_ARIA: &str = "Spectrogram level legend from -90 dBFS to 0 dBFS.";

pub(crate) fn probe_track(name: &str, id: &str, number: u32) -> Track {
    Track::fresh_scan(
        TrackId(id.to_owned()),
        PathBuf::from(id),
        TrackMetadata {
            title: Some(format!("Probe {name}")),
            artist: Some(ARTIST.to_owned()),
            album: Some("Probe Album".to_owned()),
            genre: Some("Ambient".to_owned()),
            year: Some(2024),
            track_number: Some(number),
            ..TrackMetadata::default()
        },
        Some(Duration::from_secs(180)),
        Some(44_100),
        Some(2),
        None,
    )
}

pub(crate) fn base_facts(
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
        cutoff_hz: None,
        cutoff_stability_share: None,
        cutoff_spread_khz: None,
        spectral_hole_density: None,
        resample_fingerprint: None,
        effective_bit_depth: None,
        expected_frames: None,
        decoded_frames: 0,
        integrity,
    }
}

pub(crate) fn row(
    id: &str,
    version: u32,
    source_len: u64,
    status: FidelityStatus,
    facts: Option<FidelityFacts>,
    error: Option<&str>,
) -> TrackFidelity {
    TrackFidelity {
        path: TrackId(id.to_owned()),
        analysis_version: version,
        source_len,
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

/// Each seeded row is newer than every row seeded before it, so a row written
/// after a targeted submission carries a timestamp newer than its baseline.
pub(crate) fn next_computed_at() -> i64 {
    static NEXT: AtomicI64 = AtomicI64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn ready_lossless(id: &str) -> TrackFidelity {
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
    facts.clipped_samples = 12;
    facts.clipped_runs = 2;
    facts.bandwidth_hz = Some(21_400.0);
    facts.cutoff_hz = Some(21_400.0);
    facts.cutoff_stability_share = Some(0.95);
    facts.cutoff_spread_khz = Some(0.4);
    facts.effective_bit_depth = Some(24);
    row(
        id,
        FIDELITY_ANALYSIS_VERSION,
        52_428_800,
        FidelityStatus::Ready,
        Some(facts),
        None,
    )
}

pub(crate) fn ready_lossy(id: &str) -> TrackFidelity {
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
    facts.bandwidth_hz = None;
    facts.effective_bit_depth = None;
    row(
        id,
        FIDELITY_ANALYSIS_VERSION,
        7_864_320,
        FidelityStatus::Ready,
        Some(facts),
        None,
    )
}

pub(crate) fn silent_row(id: &str) -> TrackFidelity {
    let facts = base_facts(
        AudioCodec::Flac,
        44_100,
        2,
        Some(16),
        None,
        IntegrityOutcome::NoChecksum,
    );
    row(
        id,
        FIDELITY_ANALYSIS_VERSION,
        4096,
        FidelityStatus::Silent,
        Some(facts),
        None,
    )
}

pub(crate) fn failed_row(id: &str) -> TrackFidelity {
    row(
        id,
        FIDELITY_ANALYSIS_VERSION,
        0,
        FidelityStatus::Failed,
        None,
        Some("decode failed: unsupported header"),
    )
}

/// Two findings at once: clipped samples and a checksum mismatch, the first
/// two rules' order. The findings block reads one line per finding.
pub(crate) fn ready_clipped_mismatch(id: &str) -> TrackFidelity {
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
    row(
        id,
        FIDELITY_ANALYSIS_VERSION,
        4096,
        FidelityStatus::Ready,
        Some(facts),
        None,
    )
}

/// A lossless 48 kHz row that satisfies the transcode rule and no other:
/// bandwidth below `TRANSCODE_CUTOFF_HZ`, an edge at or above
/// `TRANSCODE_MIN_EDGE_DB_PER_OCTAVE` and a dead-zone share at or above
/// `TRANSCODE_MIN_DEAD_ZONE_SHARE`, with no clipping, a verified checksum
/// and no expected frame count to truncate against. The sample rate stays
/// at 48 kHz so the upscale rule (above 48 kHz) never fires.
pub(crate) fn possible_transcode(id: &str) -> TrackFidelity {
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
    row(
        id,
        FIDELITY_ANALYSIS_VERSION,
        4096,
        FidelityStatus::Ready,
        Some(facts),
        None,
    )
}

/// A lossless 96 kHz row that satisfies the upscale rule and no other:
/// bandwidth at or below `UPSCALE_MAX_BANDWIDTH_HZ` and below
/// `UPSCALE_MAX_BANDWIDTH_FRACTION_OF_NYQUIST` of Nyquist, with a dead-zone
/// share at or above `UPSCALE_MIN_DEAD_ZONE_SHARE`. The bandwidth sits above
/// `TRANSCODE_CUTOFF_HZ` and the edge below `TRANSCODE_MIN_EDGE_DB_PER_OCTAVE`,
/// so the transcode rule cannot fire alongside it.
pub(crate) fn possible_upscale(id: &str) -> TrackFidelity {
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
    row(
        id,
        FIDELITY_ANALYSIS_VERSION,
        4096,
        FidelityStatus::Ready,
        Some(facts),
        None,
    )
}

/// A lossless 44.1 kHz row that satisfies only the inflated-bit-depth rule:
/// declared 24-bit over an effective 16-bit, with no bandwidth measurement
/// to feed the transcode or upscale rules.
pub(crate) fn possible_inflated(id: &str) -> TrackFidelity {
    let mut facts = base_facts(
        AudioCodec::Flac,
        44_100,
        2,
        Some(24),
        None,
        IntegrityOutcome::Verified,
    );
    facts.effective_bit_depth = Some(16);
    row(
        id,
        FIDELITY_ANALYSIS_VERSION,
        4096,
        FidelityStatus::Ready,
        Some(facts),
        None,
    )
}

pub(crate) fn stale_row(id: &str) -> TrackFidelity {
    let mut row = ready_lossless(id);
    row.analysis_version = FIDELITY_ANALYSIS_VERSION - 1;
    row
}

/// The inspector answer for one Track, with the grid values varying so the
/// image is not flat, and a histogram whose first and last bins stand out.
fn inspection_result(id: &str, duration: f32, width: u16, height: u16) -> FidelityInspectResult {
    let values: Vec<u8> = (0..usize::from(width) * usize::from(height))
        .map(|i| u8::try_from((i * 37) % 256).unwrap())
        .collect();
    let mut histogram = vec![1_u16; 120];
    histogram[0] = 5;
    histogram[119] = 20;
    FidelityInspectResult {
        track_id: TrackId(id.to_owned()),
        result: Ok(TrackInspection {
            track_id: TrackId(id.to_owned()),
            spectrogram: Spectrogram {
                width,
                height,
                values,
                max_frequency_hz: 24_000,
                duration_secs: duration,
            },
            loudness_histogram: histogram,
        }),
    }
}

fn silent_inspection_result(id: &str) -> FidelityInspectResult {
    let mut histogram = vec![0_u16; 120];
    histogram[0] = 0;
    FidelityInspectResult {
        track_id: TrackId(id.to_owned()),
        result: Ok(TrackInspection {
            track_id: TrackId(id.to_owned()),
            spectrogram: Spectrogram {
                width: 1,
                height: 256,
                values: vec![0_u8; 256],
                max_frequency_hz: 22_050,
                duration_secs: 90.0,
            },
            loudness_histogram: histogram,
        }),
    }
}

fn max_inspection_result(id: &str) -> FidelityInspectResult {
    FidelityInspectResult {
        track_id: TrackId(id.to_owned()),
        result: Ok(TrackInspection {
            track_id: TrackId(id.to_owned()),
            spectrogram: Spectrogram {
                width: 1024,
                height: 256,
                values: vec![200_u8; 1024 * 256],
                max_frequency_hz: 96_000,
                duration_secs: 180.0,
            },
            loudness_histogram: vec![3_u16; 120],
        }),
    }
}

fn failure_inspection_result(id: &str, reason: &str) -> FidelityInspectResult {
    FidelityInspectResult {
        track_id: TrackId(id.to_owned()),
        result: Err(LibraryError::Fidelity(reason.to_owned())),
    }
}

#[component]
fn FidelityPaneProbeApp() -> impl IntoElement {
    let alpha = probe_track("Alpha", ALPHA, 1);
    let beta = probe_track("Beta", BETA, 2);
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
    let playlist_store = MockPlaylistStore::default();
    let views = SessionViews::new(
        Box::new(query),
        Box::new(playlist_store.clone()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(store.clone()),
    );
    let fidelity = RecordingFidelity::default();
    let inspect = ScriptedFidelityInspect::default();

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
        fidelity: Arc::new(fidelity.clone()),
        fidelity_inspect: Arc::new(inspect.clone()),
        ..Default::default()
    });

    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());

    let alpha_id = alpha.id.clone();
    let beta_id = beta.id.clone();
    let log = signal(String::new());
    let log_line = log;
    let submitted_handle = fidelity.clone();
    let requests_handle = inspect.clone();

    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_shell::install(
            model,
            riff_gui::composition::surfaces(),
        ))
        .child(probe_button("probe-select-alpha", {
            let id = alpha_id.clone();
            move || state.selection.set(Some(id.clone()))
        }))
        .child(probe_button("probe-select-beta", {
            let id = beta_id.clone();
            move || state.selection.set(Some(id.clone()))
        }))
        .child(probe_button("probe-select-none", move || {
            state.selection.set(None);
        }))
        .child(probe_button("probe-select-album", move || {
            state.selection.set(None);
            let mut nav = state.nav.get();
            nav.browser_path = vec![riff_backend::app::state::BrowserSelection::Album {
                artist: ARTIST.to_owned(),
                title: "Probe Album".to_owned(),
            }];
            state.nav.set(nav);
        }))
        .child(probe_button("probe-select-removed", {
            move || {
                let mut nav = state.nav.get();
                nav.browser_path.clear();
                state.nav.set(nav);
                state.selection.set(Some(TrackId(REMOVED.to_owned())));
            }
        }))
        .child(probe_button("probe-inspect-alpha", {
            let id = alpha_id.clone();
            move || riff_gui_screens::fidelity::inspect_track(model, state, id.clone())
        }))
        .child(probe_button("probe-analyze-alpha", {
            let id = alpha_id.clone();
            move || riff_gui_screens::fidelity::analyze_track(model, state, id.clone())
        }))
        .child(probe_button("probe-inspect-beta", {
            let id = beta_id.clone();
            move || riff_gui_screens::fidelity::inspect_track(model, state, id.clone())
        }))
        .child(probe_button("probe-analyze-beta", {
            let id = beta_id.clone();
            move || riff_gui_screens::fidelity::analyze_track(model, state, id.clone())
        }))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-ready-alpha",
            alpha_id.clone(),
            ready_lossless,
        ))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-lossy-alpha",
            alpha_id.clone(),
            ready_lossy,
        ))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-silent-alpha",
            alpha_id.clone(),
            silent_row,
        ))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-failed-alpha",
            alpha_id.clone(),
            failed_row,
        ))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-clipped-mismatch-alpha",
            alpha_id.clone(),
            ready_clipped_mismatch,
        ))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-transcode-alpha",
            alpha_id.clone(),
            possible_transcode,
        ))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-upscale-alpha",
            alpha_id.clone(),
            possible_upscale,
        ))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-inflated-alpha",
            alpha_id.clone(),
            possible_inflated,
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
            "probe-seed-ready-beta",
            beta_id.clone(),
            ready_lossless,
        ))
        .child(seed_button(
            state,
            store.clone(),
            "probe-seed-silent-beta",
            beta_id.clone(),
            silent_row,
        ))
        .child(serve_button(
            &inspect,
            "probe-serve-alpha",
            inspection_result(ALPHA, 201.5, 8, 4),
        ))
        .child(serve_button(
            &inspect,
            "probe-serve-alpha-long",
            inspection_result(ALPHA, 400.0, 8, 4),
        ))
        .child(serve_button(
            &inspect,
            "probe-serve-beta",
            inspection_result(BETA, 90.0, 4, 4),
        ))
        .child(serve_button(
            &inspect,
            "probe-serve-silent-alpha",
            silent_inspection_result(ALPHA),
        ))
        .child(serve_button(
            &inspect,
            "probe-serve-silent-beta",
            silent_inspection_result(BETA),
        ))
        .child(serve_button(
            &inspect,
            "probe-serve-max-alpha",
            max_inspection_result(ALPHA),
        ))
        .child(serve_button(
            &inspect,
            "probe-serve-fail-alpha",
            failure_inspection_result(ALPHA, "decode failed: bad frame"),
        ))
        .child(probe_button("probe-report-ok", {
            let fidelity = fidelity.clone();
            move || {
                fidelity.serve_report(riff_backend::app::fidelity_pass::FidelityReport {
                    analyzed: 1,
                    failed: 0,
                    first_failure: None,
                    ..Default::default()
                });
            }
        }))
        .child(probe_button("probe-report-missing", {
            let fidelity = fidelity.clone();
            move || {
                fidelity.serve_report(riff_backend::app::fidelity_pass::FidelityReport {
                    analyzed: 0,
                    failed: 0,
                    first_failure: Some("Track is no longer in the Library".to_owned()),
                    ..Default::default()
                });
            }
        }))
        .child(probe_button("probe-read-submitted", move || {
            let entries = submitted_handle.submitted.lock_or_recover();
            let line = if entries.is_empty() {
                "submitted:none".to_owned()
            } else {
                let ids: Vec<&str> = entries
                    .iter()
                    .map(|command| match command {
                        FidelityCommand::Track(id) => short_id(id),
                        FidelityCommand::LibraryWide { .. } => "library-wide",
                    })
                    .collect();
                format!("submitted:{}", ids.join(","))
            };
            log_line.set(line);
        }))
        .child(probe_button("probe-read-requests", move || {
            let log_line = log_line;
            let requests = requests_handle.requests();
            let line = if requests.is_empty() {
                "requests:none".to_owned()
            } else {
                let ids: Vec<&str> = requests.iter().map(short_id).collect();
                format!("requests:{}", ids.join(","))
            };
            log_line.set(line);
        }))
        .child(text(move || log.get()).test_id("probe-log").role_label())
        .child(probe_button("probe-palette-light", move || {
            state.palette.set(Palette::light());
        }))
        .child(probe_button("probe-palette-dark-hc", move || {
            state.palette.set(Palette::dark().high_contrast());
        }))
        .child(probe_button("probe-palette-light-hc", move || {
            state.palette.set(Palette::light().high_contrast());
        }))
        .child(probe_button("probe-palette-dark", move || {
            state.palette.set(Palette::dark());
        }))
}

fn short_id(id: &TrackId) -> &str {
    id.0.rsplit('/').next().unwrap_or(&id.0)
}

fn serve_button(
    inspect: &ScriptedFidelityInspect,
    test_id: &'static str,
    result: FidelityInspectResult,
) -> impl IntoElement {
    let inspect = inspect.clone();
    probe_button(test_id, move || inspect.serve(result.clone()))
}

fn probe_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<FidelityPaneProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    // Tall enough for the full report and the probe's button column.
    config.viewport = size(px(1280.0), px(2400.0));
    config
}

fn start_probe() -> Headless {
    let mut app = Headless::start(probe_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app
}

/// Open the Fidelity pane from the right rail when it is folded.
fn open_fidelity(app: &mut Headless) {
    if !app.screen().matches("id:fidelity-pane").unwrap_or(false) {
        app.press("id:rail-tab-fidelity").unwrap();
        app.wait_for("id:fidelity-pane").unwrap();
    }
}

/// Open the `Measurements` disclosure. Every measured row and the loudness
/// distribution live behind it; the default report shows only its toggle row.
fn expand_measurements(app: &mut Headless) {
    if !app
        .screen()
        .matches("id:fidelity-measurements")
        .unwrap_or(false)
    {
        app.press("id:fidelity-measurements-toggle").unwrap();
        app.wait_for("id:fidelity-measurements").unwrap();
    }
}

/// Open the `Why these flags?` disclosure: the per-finding sentences, their
/// detail lines, rule lines and band-limited notes.
fn expand_findings(app: &mut Headless) {
    if !app
        .screen()
        .matches("id:fidelity-findings-expanded")
        .unwrap_or(false)
    {
        app.press("id:fidelity-findings-toggle").unwrap();
        app.wait_for("id:fidelity-findings-expanded").unwrap();
    }
}

fn wait_value(app: &mut Headless, row: usize, value: &str) {
    let selector = format!("id:fidelity-row >> nth={row} >> text:{value}");
    app.wait_for(&selector)
        .unwrap_or_else(|_| panic!("expected Fidelity row {row} to read {value:?}"));
}

fn wait_label(app: &mut Headless, row: usize, label: &str) {
    let selector = format!("id:fidelity-row >> nth={row} >> text:{label}");
    app.wait_for(&selector)
        .unwrap_or_else(|_| panic!("expected Fidelity row {row} to be labelled {label:?}"));
}

/// The measured rows' count in the open `Measurements` band. A collapsed
/// report has no row at all.
fn row_count(app: &Headless) -> usize {
    app.screen().count("id:fidelity-row").unwrap_or(0)
}

fn has_label(app: &Headless, label: &str) -> bool {
    app.screen()
        .matches(&format!("id:fidelity-rows >> text:{label}"))
        .unwrap_or(false)
}

/// Whether the report currently paints any measured row: the toggle row's
/// count is the always-visible proof, the rows themselves sit behind it.
fn measurements_collapsed(app: &Headless) -> bool {
    app.screen().count("id:fidelity-measurements").unwrap_or(0) == 0
}

#[test]
fn ready_report_shows_every_measured_row_with_definition_tooltips() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();
    wait_text(&mut app, "id:fidelity-track-title", "Probe Alpha");
    wait_text(&mut app, "id:fidelity-track-artist", "Probe Artist");

    // The default view is the summary band plus the disclosure row: the
    // twelve measured rows wait behind `Measurements`, whose row carries the
    // count.
    assert_eq!(
        row_count(&app),
        0,
        "the default report paints no measured row"
    );
    assert!(measurements_collapsed(&app));
    wait_text(&mut app, "id:fidelity-measurements-count", "12 values");
    app.wait_for("id:fidelity-measurements-toggle >> text:Measurements")
        .unwrap();

    expand_measurements(&mut app);
    assert_eq!(row_count(&app), 12, "Ready shows all twelve measured rows");
    // The expanded rows are grouped: the file facts first (Format, Integrity,
    // File size and duration), then the audio facts in their original order.
    let expected = [
        ("Format", "FLAC \u{b7} 24-bit \u{b7} 96 kHz \u{b7} stereo"),
        ("Integrity", "Checksum verified"),
        ("File size and duration", "50.0 MB \u{b7} 3:00"),
        ("Volume", "-14.2 LUFS"),
        ("Peak level", "-0.4 dBTP"),
        ("Loudness variation", "6.1 LU"),
        ("Peak headroom", "13.8 LU"),
        ("Clipped samples", "12 samples, 2 runs"),
        ("Highest audible frequency", "21.4 kHz"),
        ("Cutoff stability", "95%"),
        ("Cutoff spread", "0.4 kHz"),
        ("Actual bit depth", "24-bit"),
    ];
    for (index, (label, value)) in expected.iter().enumerate() {
        wait_label(&mut app, index, label);
        wait_value(&mut app, index, value);
    }

    // Every row carries its short definition in the shared tooltip visuals.
    // The definition tooltips follow the grouped row order: the file group's
    // three definitions first, then the audio group's.
    let definitions = [
        "Codec, declared bit depth, lossy bitrate, sample rate and channels.",
        "Container checksum result for the decoded audio.",
        "Source file size and decoded audio length.",
        "Integrated loudness (BS.1770-4 gated) in LUFS.",
        "Maximum true peak across channels in dBTP.",
        "Loudness range in LU; not dynamic range or crest factor.",
        "True peak minus integrated loudness, in LU.",
        "Samples at or above full scale and runs of three or more clipped samples; lossless codecs only.",
        "Highest frequency within 60 dB of the average spectrum peak.",
        "Share of frames whose highest loud frequency falls in the same 0.5 kHz band.",
        "Spread of the highest loud frequency between frames (10th to 90th percentile).",
        "Bit depth the decoded samples actually use.",
    ];
    for (index, definition) in definitions.iter().enumerate() {
        let value = format!("id:fidelity-row >> nth={index} >> id:fidelity-row-value");
        app.hover(&value).unwrap();
        app.wait_for(&format!("id:fidelity-row-tooltip >> text:{definition}"))
            .unwrap_or_else(|_| panic!("row {index} definition tooltip did not show"));
    }
    // Leave the pointer off the rows so later assertions read clean state.
    app.press("id:probe-select-alpha").unwrap();

    // The footer is gone: neither its copy line nor its calibration line
    // renders. The calibration note is the tooltip on the `Measurements`
    // row, reachable by hovering it.
    assert_eq!(
        app.screen().count("id:fidelity-footer").unwrap_or(0),
        0,
        "the report carries no footer"
    );
    assert_eq!(
        app.screen().count("id:fidelity-calibration").unwrap_or(0),
        0,
        "the calibration line is no longer a visible text"
    );
    assert!(
        !app.screen()
            .texts()
            .iter()
            .any(|text| text.trim() == CALIBRATION),
        "the calibration line is not visible copy"
    );
    app.hover("id:fidelity-measurements-toggle").unwrap();
    app.wait_for(&format!(
        "id:fidelity-measurements-tooltip >> text:{CALIBRATION}"
    ))
    .unwrap_or_else(|_| panic!("the measurements row's tooltip carries the calibration line"));
    app.press("id:probe-select-alpha").unwrap();

    app.wait_for("id:fidelity-inspector-loading").unwrap();
    read_log(
        &mut app,
        "probe-read-requests",
        &format!("requests:{}", short_id(&TrackId(ALPHA.to_owned()))),
    );
}

#[test]
fn lossy_ready_reads_not_measured_and_clipping_not_applicable() {
    let mut app = start_probe();
    app.press("id:probe-seed-lossy-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();
    expand_measurements(&mut app);

    wait_value(
        &mut app,
        0,
        "MP3 \u{b7} 192 kbps \u{b7} 44.1 kHz \u{b7} stereo",
    );
    // The expanded rows are grouped: the file facts first (Format, Integrity,
    // File size and duration), then the audio facts in their original order.
    wait_label(&mut app, 1, "Integrity");
    wait_value(&mut app, 1, "Not applicable");
    wait_label(&mut app, 3, "Volume");
    wait_value(&mut app, 3, "-9.5 LUFS");
    wait_label(&mut app, 4, "Peak level");
    wait_value(&mut app, 4, "Not measured");
    wait_label(&mut app, 5, "Loudness variation");
    wait_value(&mut app, 5, "4.2 LU");
    wait_label(&mut app, 6, "Peak headroom");
    wait_value(&mut app, 6, "Not measured");
    wait_label(&mut app, 7, "Clipped samples");
    wait_value(&mut app, 7, "Not applicable");
    wait_label(&mut app, 8, "Highest audible frequency");
    wait_value(&mut app, 8, "Not measured");
    wait_label(&mut app, 9, "Cutoff stability");
    wait_value(&mut app, 9, "Not measured");
    wait_label(&mut app, 10, "Cutoff spread");
    wait_value(&mut app, 10, "Not measured");
    wait_label(&mut app, 11, "Actual bit depth");
    wait_value(&mut app, 11, "Not measured");
    // Never a zero or -Infinity for an undefined measurement. The scan is
    // scoped to the report so the probe's own button ids stay out of it.
    let texts = app
        .screen()
        .match_texts("id:fidelity-report")
        .unwrap()
        .join("\n");
    assert!(!texts.contains("-Infinity"), "no -Infinity is shown");
    assert!(!texts.contains("-inf"), "no -inf is shown");
}

#[test]
fn silent_report_keeps_file_rows_and_zeroed_visuals_without_signal_rows() {
    let mut app = start_probe();
    app.press("id:probe-seed-silent-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();
    app.press("id:probe-serve-silent-alpha").unwrap();
    app.wait_for("id:fidelity-spectrogram-image").unwrap();

    // The silent report's disclosure row carries its count; the three file
    // rows wait behind it.
    wait_text(&mut app, "id:fidelity-measurements-count", "3 values");
    expand_measurements(&mut app);
    assert_eq!(
        row_count(&app),
        3,
        "Silent keeps Format, Integrity and File size and duration"
    );
    wait_label(&mut app, 0, "Format");
    wait_value(
        &mut app,
        0,
        "FLAC \u{b7} 16-bit \u{b7} 44.1 kHz \u{b7} stereo",
    );
    wait_label(&mut app, 1, "Integrity");
    wait_value(&mut app, 1, "No checksum");
    wait_label(&mut app, 2, "File size and duration");
    wait_value(&mut app, 2, "4.0 KB \u{b7} 3:00");
    for absent in [
        "Volume",
        "Peak level",
        "Loudness variation",
        "Peak headroom",
        "Clipped samples",
        "Highest audible frequency",
        "Actual bit depth",
    ] {
        assert!(!has_label(&app, absent), "Silent omits {absent}");
    }
    wait_text(&mut app, "id:fidelity-freq-max", "22.1 kHz");
    wait_text(&mut app, "id:fidelity-freq-min", "0 kHz");
    wait_text(&mut app, "id:fidelity-time-max", "3:00");
    assert_eq!(
        app.screen().count("id:fidelity-histogram-bar").unwrap(),
        120,
        "the zeroed histogram still keeps 120 bar slots"
    );
    let empty_bin = app
        .screen()
        .view_style("id:fidelity-histogram-bar >> nth=0")
        .unwrap()
        .unwrap();
    assert_eq!(
        empty_bin.background_color, None,
        "an empty loudness bin paints no bar"
    );
    // The caption is no longer a visible line: it rides on the chart as a
    // tooltip, and the chart only exists inside the open disclosure.
    assert_eq!(
        app.screen()
            .count("id:fidelity-histogram-caption")
            .unwrap_or(0),
        0,
        "the caption is not a visible text"
    );
    app.hover("id:fidelity-histogram").unwrap();
    app.wait_for(&format!("id:fidelity-histogram-caption >> text:{CAPTION}"))
        .unwrap_or_else(|_| panic!("the histogram tooltip carries its caption"));
}

#[test]
fn failed_row_shows_the_stored_reason_without_automatic_retry_and_retry_submits() {
    let mut app = start_probe();
    app.press("id:probe-seed-failed-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();
    app.wait_for("id:fidelity-failed").unwrap();
    wait_text(
        &mut app,
        "id:fidelity-failed-reason",
        "Fidelity error: decode failed: unsupported header",
    );
    wait_text(&mut app, "id:fidelity-track-title", "Probe Alpha");
    assert_eq!(row_count(&app), 0, "Failed shows no measured rows");
    assert_eq!(
        app.screen().count("id:fidelity-flag-line").unwrap_or(0),
        0,
        "a failed row invents no finding line"
    );
    assert_eq!(
        app.screen().count("id:fidelity-flags").unwrap_or(0),
        0,
        "a failed row carries no flags block"
    );
    assert_eq!(
        app.screen()
            .count("id:fidelity-spectrogram-image")
            .unwrap_or(0),
        0
    );
    app.wait_for("id:fidelity-failed-retry").unwrap();
    // The pane gives it time: nothing retries the analysis or the inspector
    // until the listener presses Retry.
    app.wait(Duration::from_millis(120)).unwrap();
    read_log(&mut app, "probe-read-submitted", "submitted:none");
    read_log(&mut app, "probe-read-requests", "requests:none");

    app.press("id:fidelity-failed-retry").unwrap();
    app.wait_for("id:fidelity-analyzing").unwrap();
    read_log(&mut app, "probe-read-submitted", "submitted:alpha.flac");
}

#[test]
fn summary_band_leads_the_report_and_discloses_the_finding_evidence() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();

    // The one finding the fixture's facts support, in the shared formatter's
    // exact wording — the Properties Flags row's sentence.
    wait_text(&mut app, "id:fidelity-flags-count", "1 flag");
    wait_text(
        &mut app,
        "id:fidelity-summary-line",
        "Clipped: 12 samples in 2 runs.",
    );
    // The per-finding evidence sits behind `Why these flags?`.
    assert_eq!(
        app.screen().count("id:fidelity-flag-line").unwrap_or(0),
        0,
        "the finding line is not visible while collapsed"
    );
    assert_eq!(
        app.screen().count("id:fidelity-flag-rule").unwrap_or(0),
        0,
        "no rule line is visible while collapsed"
    );
    assert_eq!(
        app.screen().count("id:fidelity-flag-note").unwrap_or(0),
        0,
        "no alternative-cause note is visible while collapsed"
    );
    assert_eq!(
        app.screen().count("id:fidelity-flag-marker").unwrap_or(0),
        1,
        "the summary count carries the one alert marker"
    );
    app.wait_for("id:fidelity-findings-toggle").unwrap();

    // Expanding the disclosure reveals the finding's own line and its marker.
    expand_findings(&mut app);
    wait_text(
        &mut app,
        "id:fidelity-flag-line",
        "Clipped: 12 samples in 2 runs.",
    );
    assert_eq!(
        app.screen().count("id:fidelity-flag-marker").unwrap_or(0),
        1,
        "the finding line carries its alert marker"
    );

    // The bands read top to bottom: identity, summary, spectrogram, then the
    // measurements disclosure. The measured rows live only inside the open
    // measurements band.
    app.press("id:probe-serve-alpha").unwrap();
    app.wait_for("id:fidelity-spectrogram-image").unwrap();
    let identity = bounds_of(&app, app.screen().id("id:fidelity-identity").unwrap());
    let summary = bounds_of(&app, app.screen().id("id:fidelity-flags").unwrap());
    let spectrum = bounds_of(&app, app.screen().id("id:fidelity-spectrogram").unwrap());
    let toggle = bounds_of(
        &app,
        app.screen().id("id:fidelity-measurements-toggle").unwrap(),
    );
    assert!(
        identity.3 <= summary.1 && summary.3 <= spectrum.1 && spectrum.3 <= toggle.1,
        "identity {identity:?}, summary {summary:?}, spectrum {spectrum:?}, toggle {toggle:?}"
    );
    assert_eq!(
        row_count(&app),
        0,
        "the measured rows sit behind the closed measurements disclosure"
    );
    expand_measurements(&mut app);
    assert_eq!(
        row_count(&app),
        12,
        "the open measurements band shows all twelve rows"
    );
    // No duplicate finding marker: the expanded rows render clean, and the
    // summary band owns the emphasis.
    assert_eq!(
        app.screen()
            .count("id:fidelity-measurements >> id:fidelity-flag-marker")
            .unwrap_or(0),
        0,
        "flagged rows render clean inside the measurements band"
    );
    assert_eq!(
        app.screen().count("id:fidelity-flags-none").unwrap_or(0),
        0,
        "a finding replaces the no-flags note"
    );
}

#[test]
fn no_findings_read_no_flags_found_with_the_no_certificate_note() {
    let mut app = start_probe();
    app.press("id:probe-seed-silent-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();

    wait_text(&mut app, "id:fidelity-flags-none", "No flags found");
    wait_text(
        &mut app,
        "id:fidelity-flags-note",
        "A clean spectrum is not a certificate of lossless provenance.",
    );
    assert_eq!(
        app.screen().count("id:fidelity-flag-line").unwrap_or(0),
        0,
        "a clean read invents no finding line"
    );
    // A clean summary carries no count, no alert marker and no disclosure
    // trigger: only the no-flags line and its one caveat.
    assert_eq!(
        app.screen().count("id:fidelity-flags-count").unwrap_or(0),
        0,
        "a clean summary has no finding count"
    );
    assert_eq!(
        app.screen().count("id:fidelity-flag-marker").unwrap_or(0),
        0,
        "a clean summary carries no alert marker"
    );
    assert_eq!(
        app.screen()
            .count("id:fidelity-findings-toggle")
            .unwrap_or(0),
        0,
        "a clean summary carries no Why-these-flags trigger"
    );
    // The silent report's three measured rows wait behind the disclosure.
    wait_text(&mut app, "id:fidelity-measurements-count", "3 values");
    expand_measurements(&mut app);
    assert_eq!(row_count(&app), 3);
    wait_label(&mut app, 0, "Format");
    wait_label(&mut app, 2, "File size and duration");
}

#[test]
fn multiple_findings_read_one_line_each_from_the_shared_formatter() {
    let mut app = start_probe();
    app.press("id:probe-seed-clipped-mismatch-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();

    // The summary band leads: the count and the first finding's sentence.
    wait_text(&mut app, "id:fidelity-flags-count", "2 flags");
    wait_text(
        &mut app,
        "id:fidelity-summary-line",
        "Clipped: 12 samples in 2 runs.",
    );
    assert_eq!(
        app.screen().count("id:fidelity-flag-line").unwrap_or(0),
        0,
        "the finding lines are not visible while collapsed"
    );
    assert_eq!(
        app.screen().count("id:fidelity-flag-marker").unwrap_or(0),
        1,
        "the summary count carries one alert marker"
    );

    // Expanding reveals one line per finding; the summary band's one marker
    // is never doubled by the expanded lines.
    expand_findings(&mut app);
    assert_eq!(
        app.screen().count("id:fidelity-flag-line").unwrap(),
        2,
        "one line per finding"
    );
    assert_eq!(
        app.screen().count("id:fidelity-flag-marker").unwrap(),
        1,
        "the summary count owns the only alert marker"
    );
    wait_text(
        &mut app,
        "id:fidelity-flag-line >> nth=0",
        "Clipped: 12 samples in 2 runs.",
    );
    wait_text(
        &mut app,
        "id:fidelity-flag-line >> nth=1",
        "FLAC checksum mismatch.",
    );
    wait_text(
        &mut app,
        "id:fidelity-flag-detail",
        "The audio does not match the checksum the encoder wrote.",
    );
    // The measured rows behind the findings stay available, Integrity
    // included: the block adds interpretation without hiding evidence. The
    // expanded rows render clean, so no marker is painted twice.
    assert_eq!(
        app.screen()
            .count("id:fidelity-measurements >> id:fidelity-flag-marker")
            .unwrap_or(0),
        0,
        "flagged rows render clean inside the measurements band"
    );
    wait_text(&mut app, "id:fidelity-measurements-count", "12 values");
    expand_measurements(&mut app);
    assert_eq!(row_count(&app), 12);
    wait_label(&mut app, 1, "Integrity");
    wait_value(&mut app, 1, "Checksum mismatch");
}

/// The transcode rule line in the en dictionary, with the thresholds read
/// from the rule constants and the fixture's measured values.
const TRANSCODE_RULE: &str = "Rule: the spectrum stops below 19.5 kHz, the edge is at or above 60 dB per octave, and the dead-zone share is at or above 70%. Measured: 18.0 kHz, 72.5 dB per octave, 82%.";
const UPSCALE_RULE: &str = "Rule: bandwidth at or below 30 kHz and below 90% of Nyquist, dead-zone share at or above 70%. Measured: 28.0 kHz in a 96 kHz file, dead-zone share 75%.";
const INFLATED_RULE: &str = "Rule: declared bits above 16-bit and effective bits at or below 16-bit. Measured: 24-bit declared, 16-bit effective.";
const BAND_LIMITED_NOTE: &str = "A genuinely band-limited master \u{2014} a dark acoustic recording or a vintage source \u{2014} can look the same. This is evidence, not proof.";

#[test]
fn transcode_finding_reads_sentence_rule_and_note_in_order() {
    let mut app = start_probe();
    app.press("id:probe-seed-transcode-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();

    wait_text(&mut app, "id:fidelity-flags-count", "1 flag");
    // The rule line and the band-limited note sit behind the disclosure.
    assert_eq!(
        app.screen().count("id:fidelity-flag-rule").unwrap_or(0),
        0,
        "the rule line is not visible while collapsed"
    );
    assert_eq!(
        app.screen().count("id:fidelity-flag-note").unwrap_or(0),
        0,
        "the alternative-cause note is not visible while collapsed"
    );
    expand_findings(&mut app);
    wait_text(
        &mut app,
        "id:fidelity-flag-line",
        "Possible transcode: the spectrum stops near 18.0 kHz.",
    );
    wait_text(
        &mut app,
        "id:fidelity-flag-detail",
        "A lossless file at 48 kHz should carry content to 24.0 kHz.",
    );
    wait_text(&mut app, "id:fidelity-flag-rule", TRANSCODE_RULE);
    wait_text(&mut app, "id:fidelity-flag-note", BAND_LIMITED_NOTE);

    // The sentence leads, the rule states the thresholds, the note follows.
    let sentence = bounds_of(&app, app.screen().id("id:fidelity-flag-line").unwrap());
    let rule = bounds_of(&app, app.screen().id("id:fidelity-flag-rule").unwrap());
    let note = bounds_of(&app, app.screen().id("id:fidelity-flag-note").unwrap());
    assert!(
        sentence.1 < rule.1 && rule.3 <= note.1,
        "sentence {sentence:?}, rule {rule:?}, note {note:?}"
    );
}

#[test]
fn upscale_finding_reads_sentence_rule_and_note_in_order() {
    let mut app = start_probe();
    app.press("id:probe-seed-upscale-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();

    wait_text(&mut app, "id:fidelity-flags-count", "1 flag");
    assert_eq!(
        app.screen().count("id:fidelity-flag-rule").unwrap_or(0),
        0,
        "the rule line is not visible while collapsed"
    );
    expand_findings(&mut app);
    wait_text(
        &mut app,
        "id:fidelity-flag-line",
        "Possible upscale: little content above 28.0 kHz in a 96 kHz file.",
    );
    wait_text(
        &mut app,
        "id:fidelity-flag-detail",
        "Real content in a 96 kHz file reaches past 30 kHz.",
    );
    wait_text(&mut app, "id:fidelity-flag-rule", UPSCALE_RULE);
    wait_text(&mut app, "id:fidelity-flag-note", BAND_LIMITED_NOTE);

    let sentence = bounds_of(&app, app.screen().id("id:fidelity-flag-line").unwrap());
    let rule = bounds_of(&app, app.screen().id("id:fidelity-flag-rule").unwrap());
    let note = bounds_of(&app, app.screen().id("id:fidelity-flag-note").unwrap());
    assert!(
        sentence.1 < rule.1 && rule.3 <= note.1,
        "sentence {sentence:?}, rule {rule:?}, note {note:?}"
    );
}

#[test]
fn inflated_bit_depth_finding_reads_its_rule_and_no_band_limited_note() {
    let mut app = start_probe();
    app.press("id:probe-seed-inflated-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();

    assert_eq!(
        app.screen().count("id:fidelity-flag-rule").unwrap_or(0),
        0,
        "the rule line is not visible while collapsed"
    );
    expand_findings(&mut app);
    wait_text(
        &mut app,
        "id:fidelity-flag-line",
        "Possible inflated bit depth: 24-bit container using about 16 bits.",
    );
    wait_text(&mut app, "id:fidelity-flag-rule", INFLATED_RULE);
    assert_eq!(
        app.screen().count("id:fidelity-flag-note").unwrap_or(0),
        0,
        "the inflated-bit-depth finding carries no alternative-cause note"
    );
}

#[test]
fn clean_and_direct_findings_carry_no_rule_line_and_no_alternative_cause_note() {
    // A clean row: the no-flags note, never a rule line or the band-limited note.
    let mut app = start_probe();
    app.press("id:probe-seed-silent-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();
    wait_text(&mut app, "id:fidelity-flags-none", "No flags found");
    assert_eq!(
        app.screen().count("id:fidelity-flag-rule").unwrap_or(0),
        0,
        "a clean row carries no rule line"
    );
    assert_eq!(
        app.screen().count("id:fidelity-flag-note").unwrap_or(0),
        0,
        "a clean row carries no alternative-cause note"
    );

    // A direct measurement (clipped + checksum mismatch): evidence without a
    // rule or an alternative-cause note. Both lines sit behind the disclosure.
    let mut app = start_probe();
    app.press("id:probe-seed-clipped-mismatch-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();
    assert_eq!(
        app.screen().count("id:fidelity-flag-line").unwrap_or(0),
        0,
        "a direct measurement's lines are not visible while collapsed"
    );
    expand_findings(&mut app);
    assert_eq!(app.screen().count("id:fidelity-flag-line").unwrap(), 2);
    assert_eq!(
        app.screen().count("id:fidelity-flag-rule").unwrap_or(0),
        0,
        "a direct measurement carries no rule line"
    );
    assert_eq!(
        app.screen().count("id:fidelity-flag-note").unwrap_or(0),
        0,
        "a direct measurement carries no alternative-cause note"
    );
}

#[test]
fn no_report_state_carries_a_footer_and_calibration_rides_the_measurements_row() {
    // Every report state paints no footer and no visible calibration line:
    // the calibration note is the tooltip on the `Measurements` row, which
    // exists only when the report has measured facts.
    for (seed, wait, has_measurements) in [
        (
            "id:probe-seed-ready-alpha",
            "id:fidelity-measurements-toggle",
            true,
        ),
        (
            "id:probe-seed-silent-alpha",
            "id:fidelity-measurements-toggle",
            true,
        ),
        ("id:probe-seed-failed-alpha", "id:fidelity-failed", false),
    ] {
        let mut app = start_probe();
        app.press(seed).unwrap();
        app.press("id:probe-select-alpha").unwrap();
        open_fidelity(&mut app);
        app.wait_for("id:fidelity-report").unwrap();
        app.wait_for(wait).unwrap();
        assert_eq!(
            app.screen().count("id:fidelity-footer").unwrap_or(0),
            0,
            "no report state carries a footer"
        );
        assert_eq!(
            app.screen().count("id:fidelity-calibration").unwrap_or(0),
            0,
            "no report state paints the calibration line as a visible text"
        );
        assert!(
            !app.screen()
                .texts()
                .iter()
                .any(|text| text.trim() == CALIBRATION),
            "the calibration line is never visible copy"
        );
        if has_measurements {
            app.hover("id:fidelity-measurements-toggle").unwrap();
            app.wait_for(&format!(
                "id:fidelity-measurements-tooltip >> text:{CALIBRATION}"
            ))
            .unwrap_or_else(|_| {
                panic!("the measurements row's tooltip carries the calibration line")
            });
        } else {
            assert_eq!(
                app.screen()
                    .count("id:fidelity-measurements-toggle")
                    .unwrap_or(0),
                0,
                "a failed report carries no measurements row"
            );
        }
    }
}

#[test]
fn failed_analysis_has_no_flag_line_and_offers_retry() {
    let mut app = start_probe();
    app.press("id:probe-seed-failed-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();
    app.wait_for("id:fidelity-failed").unwrap();
    wait_text(
        &mut app,
        "id:fidelity-failed-reason",
        "Fidelity error: decode failed: unsupported header",
    );
    app.wait_for("id:fidelity-failed-retry").unwrap();
    assert_eq!(
        app.screen().count("id:fidelity-flag-line").unwrap_or(0),
        0,
        "a failed analysis shows no finding line"
    );
    assert_eq!(
        app.screen().count("id:fidelity-flags").unwrap_or(0),
        0,
        "a failed analysis shows no flags block"
    );
    assert_eq!(row_count(&app), 0, "Failed shows no measured rows");
}

#[test]
fn unanalyzed_followed_selection_does_not_submit_and_explicit_open_analyzes() {
    let mut app = start_probe();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-unanalyzed").unwrap();
    app.wait_for("id:fidelity-unanalyzed >> text:Not analyzed")
        .unwrap();
    assert_eq!(row_count(&app), 0);
    assert_eq!(
        app.screen().count("id:fidelity-flags").unwrap_or(0),
        0,
        "an unanalyzed Track shows no flags block"
    );
    assert_eq!(
        app.screen().count("id:fidelity-flag-line").unwrap_or(0),
        0,
        "an unanalyzed Track shows no finding line"
    );
    app.wait(Duration::from_millis(120)).unwrap();
    read_log(&mut app, "probe-read-submitted", "submitted:none");

    // Explicit open with no current Passport submits analysis and analyzes.
    app.press("id:probe-inspect-alpha").unwrap();
    app.wait_for("id:fidelity-analyzing").unwrap();
    read_log(&mut app, "probe-read-submitted", "submitted:alpha.flac");
    read_log(&mut app, "probe-read-requests", "requests:none");

    // The row lands on the new fidelity revision: the disclosure row shows
    // its count and the pane requests inspector data.
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.wait_for("id:fidelity-measurements-toggle").unwrap();
    wait_text(&mut app, "id:fidelity-measurements-count", "12 values");
    expand_measurements(&mut app);
    wait_value(
        &mut app,
        0,
        "FLAC \u{b7} 24-bit \u{b7} 96 kHz \u{b7} stereo",
    );
    app.wait_for("id:fidelity-inspector-loading").unwrap();
    read_log(&mut app, "probe-read-requests", "requests:alpha.flac");
    assert_eq!(
        app.screen()
            .count("id:fidelity-spectrogram-image")
            .unwrap_or(0),
        0,
        "the visual parts wait for the inspector result"
    );
    app.press("id:probe-serve-alpha").unwrap();
    app.wait_for("id:fidelity-spectrogram-image").unwrap();
}

#[test]
fn explicit_inspect_shows_current_passport_immediately_and_requests_inspector() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-inspect-alpha").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.wait_for("id:fidelity-report").unwrap();
    assert!(
        app.screen().selected("id:rail-tab-fidelity").unwrap(),
        "explicit open activates the Fidelity tab"
    );
    expand_measurements(&mut app);
    wait_value(
        &mut app,
        0,
        "FLAC \u{b7} 24-bit \u{b7} 96 kHz \u{b7} stereo",
    );
    read_log(&mut app, "probe-read-submitted", "submitted:none");
    read_log(&mut app, "probe-read-requests", "requests:alpha.flac");
    app.wait_for("id:fidelity-inspector-loading").unwrap();
}

#[test]
fn stale_version_row_counts_as_unanalyzed_for_follow_and_explicit_open() {
    let mut app = start_probe();
    app.press("id:probe-seed-stale-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-unanalyzed").unwrap();
    assert_eq!(
        row_count(&app),
        0,
        "a stale-version row shows no measured rows"
    );

    app.press("id:probe-inspect-alpha").unwrap();
    app.wait_for("id:fidelity-analyzing").unwrap();
    read_log(&mut app, "probe-read-submitted", "submitted:alpha.flac");
    assert_eq!(
        app.screen().count("id:fidelity-unanalyzed").unwrap_or(0),
        0,
        "analyzing replaces the unanalyzed content"
    );
}

#[test]
fn analyze_submits_unconditionally_and_shows_analyzing_until_the_new_row_lands() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    app.press("id:probe-analyze-alpha").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.wait_for("id:fidelity-analyzing").unwrap();
    assert!(app.screen().selected("id:rail-tab-fidelity").unwrap());
    read_log(&mut app, "probe-read-submitted", "submitted:alpha.flac");
    assert_eq!(
        row_count(&app),
        0,
        "the old facts are replaced by the analyzing state"
    );
    assert_eq!(
        app.screen().count("id:fidelity-flags").unwrap_or(0),
        0,
        "analyzing hides the previous Passport's flags block"
    );
    assert_eq!(
        app.screen().count("id:fidelity-flag-line").unwrap_or(0),
        0,
        "analyzing hides the previous Passport's finding lines"
    );
    assert_eq!(
        app.screen()
            .count("id:fidelity-spectrogram-image")
            .unwrap_or(0),
        0
    );

    // The new row lands on a newer fidelity revision.
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.wait_for("id:fidelity-measurements-toggle").unwrap();
    read_log(&mut app, "probe-read-requests", "requests:alpha.flac");
}

#[test]
fn fidelity_header_analyze_button_shows_only_for_a_selected_track_and_analyzes_it() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();

    // A resolved selected Track mounts the header action beside FIDELITY.
    app.wait_for("id:fidelity-analyze").unwrap();
    app.wait_for("id:fidelity-analyze >> text:Analyze").unwrap();
    app.wait_for("label:Analyze Fidelity").unwrap();

    // The press submits a targeted analysis for the selected Track
    // unconditionally, even though a current Passport exists.
    app.press("id:fidelity-analyze").unwrap();
    app.wait_for("id:fidelity-analyzing").unwrap();
    read_log(&mut app, "probe-read-submitted", "submitted:alpha.flac");
    assert!(
        app.screen().selected("id:rail-tab-fidelity").unwrap(),
        "the press stays on the Fidelity tab"
    );
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.wait_for("id:fidelity-measurements-toggle").unwrap();

    // Following the selection retargets the action at the new Track.
    app.press("id:probe-select-beta").unwrap();
    wait_text(&mut app, "id:fidelity-track-title", "Probe Beta");
    app.press("id:fidelity-analyze").unwrap();
    app.wait_for("id:fidelity-analyzing").unwrap();
    read_log(
        &mut app,
        "probe-read-submitted",
        "submitted:alpha.flac,beta.mp3",
    );
    // Alpha's queued report settles Alpha's FIFO slot; Beta's settles Beta.
    app.press("id:probe-report-ok").unwrap();
    app.press("id:probe-report-ok").unwrap();
    app.wait_for("id:fidelity-unanalyzed").unwrap();

    // No selection: the placeholder carries no action.
    app.press("id:probe-select-none").unwrap();
    app.wait_for("id:fidelity-placeholder").unwrap();
    assert_eq!(
        app.screen().count("id:fidelity-analyze").unwrap_or(0),
        0,
        "no selection shows no Analyze action"
    );

    // An entity selection is not a Track: no action.
    app.press("id:probe-select-album").unwrap();
    app.wait_for("id:fidelity-placeholder").unwrap();
    assert_eq!(app.screen().count("id:fidelity-analyze").unwrap_or(0), 0);

    // A selected Track on an unsupported view: no action.
    app.press("id:probe-select-alpha").unwrap();
    wait_text(&mut app, "id:fidelity-track-title", "Probe Alpha");
    app.wait_for("id:fidelity-analyze").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app.wait_for("id:fidelity-placeholder").unwrap();
    assert_eq!(app.screen().count("id:fidelity-analyze").unwrap_or(0), 0);
    app.press("id:rail-tab-library").unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("id:fidelity-analyze").unwrap();

    // A removed Track shows the empty state with no action.
    app.press("id:probe-select-removed").unwrap();
    app.wait_for("id:fidelity-removed").unwrap();
    assert_eq!(app.screen().count("id:fidelity-analyze").unwrap_or(0), 0);
}

#[test]
fn a_worker_report_settles_analyzing_with_its_failure_reason() {
    let mut app = start_probe();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.press("id:probe-analyze-alpha").unwrap();
    app.wait_for("id:fidelity-analyzing").unwrap();
    app.press("id:probe-report-missing").unwrap();
    app.wait_for("id:fidelity-failed").unwrap();
    wait_text(
        &mut app,
        "id:fidelity-failed-reason",
        "Fidelity error: Track is no longer in the Library",
    );
    assert_eq!(
        row_count(&app),
        0,
        "no numeric rows for a settled analysis failure"
    );
}

#[test]
fn an_earlier_tracks_report_does_not_settle_or_fail_a_later_track() {
    let mut app = start_probe();
    app.press("id:probe-analyze-alpha").unwrap();
    app.wait_for("id:fidelity-analyzing").unwrap();
    app.press("id:probe-analyze-beta").unwrap();
    wait_text(&mut app, "id:fidelity-track-title", "Probe Beta");
    app.wait_for("id:fidelity-analyzing").unwrap();

    // Alpha's failure report belongs to Alpha; Beta is still analyzing and
    // must not show Alpha's failure.
    app.press("id:probe-report-missing").unwrap();
    app.wait(Duration::from_millis(120)).unwrap();
    assert_eq!(
        app.screen().count("id:fidelity-analyzing").unwrap_or(0),
        1,
        "Alpha's report leaves Beta analyzing"
    );
    assert_eq!(
        app.screen().count("id:fidelity-failed").unwrap_or(0),
        0,
        "Alpha's failure is never painted on Beta"
    );

    // Beta's own report settles Beta with its failure reason.
    app.press("id:probe-report-missing").unwrap();
    app.wait_for("id:fidelity-failed").unwrap();
    wait_text(
        &mut app,
        "id:fidelity-failed-reason",
        "Fidelity error: Track is no longer in the Library",
    );
    assert_eq!(
        row_count(&app),
        0,
        "Beta stays in the settled failure state"
    );

    // The failure belongs to Beta, not Alpha.
    app.press("id:probe-select-alpha").unwrap();
    wait_text(&mut app, "id:fidelity-track-title", "Probe Alpha");
    app.wait_for_gone("id:fidelity-failed", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:fidelity-unanalyzed").unwrap();
}

#[test]
fn an_earlier_tracks_row_landing_does_not_settle_a_later_track() {
    let mut app = start_probe();
    // Beta already carries a Passport, so a naive revision check would settle
    // Beta the moment Alpha's row lands.
    app.press("id:probe-seed-ready-beta").unwrap();
    app.press("id:probe-analyze-alpha").unwrap();
    app.wait_for("id:fidelity-analyzing").unwrap();
    app.press("id:probe-analyze-beta").unwrap();
    wait_text(&mut app, "id:fidelity-track-title", "Probe Beta");
    app.wait_for("id:fidelity-analyzing").unwrap();

    app.press("id:probe-seed-ready-alpha").unwrap();
    app.wait(Duration::from_millis(120)).unwrap();
    assert_eq!(
        app.screen().count("id:fidelity-analyzing").unwrap_or(0),
        1,
        "Alpha's row landing leaves Beta analyzing"
    );
    assert_eq!(
        row_count(&app),
        0,
        "Beta's old Passport stays hidden while Beta analyzes"
    );

    // Alpha's own success report also leaves Beta analyzing.
    app.press("id:probe-report-ok").unwrap();
    app.wait(Duration::from_millis(120)).unwrap();
    assert_eq!(
        app.screen().count("id:fidelity-analyzing").unwrap_or(0),
        1,
        "Alpha's success report leaves Beta analyzing"
    );

    // Beta's own row landing settles Beta and shows its new facts.
    app.press("id:probe-seed-ready-beta").unwrap();
    app.wait_for("id:fidelity-measurements-toggle").unwrap();
    expand_measurements(&mut app);
    wait_value(
        &mut app,
        0,
        "FLAC \u{b7} 24-bit \u{b7} 96 kHz \u{b7} stereo",
    );
    assert_eq!(
        app.screen().count("id:fidelity-analyzing").unwrap_or(0),
        0,
        "Beta's own row settles its analyzing state"
    );
}

#[test]
fn following_selection_never_auto_opens_switches_tabs_or_submits() {
    let mut app = start_probe();
    app.wait_for("id:track-row").unwrap();
    // Folded Fidelity on the active right tab: selection moves keep it
    // folded and keep the active tab.
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for_gone("id:fidelity-pane", Duration::from_secs(2))
        .unwrap();
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:track-row >> nth=0 >> text:Probe Alpha")
        .unwrap();
    assert_eq!(app.screen().count("id:fidelity-pane").unwrap_or(0), 0);
    assert!(app.screen().selected("id:rail-tab-fidelity").unwrap());
    app.press("id:track-row >> nth=1").unwrap();
    app.wait_for("id:track-row >> nth=1 >> text:Probe Beta")
        .unwrap();
    assert_eq!(app.screen().count("id:fidelity-pane").unwrap_or(0), 0);
    assert!(app.screen().selected("id:rail-tab-fidelity").unwrap());
    read_log(&mut app, "probe-read-submitted", "submitted:none");

    // Open Fidelity follows the selection in place and stays on its tab.
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.wait_for("id:fidelity-unanalyzed").unwrap();
    app.press("id:track-row >> nth=0").unwrap();
    wait_text(&mut app, "id:fidelity-track-title", "Probe Alpha");
    app.wait_for("id:fidelity-unanalyzed").unwrap();
    app.press("id:track-row >> nth=1").unwrap();
    wait_text(&mut app, "id:fidelity-track-title", "Probe Beta");
    app.wait_for("id:fidelity-unanalyzed").unwrap();
    assert!(app.screen().selected("id:rail-tab-fidelity").unwrap());
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    read_log(&mut app, "probe-read-submitted", "submitted:none");
    read_log(&mut app, "probe-read-requests", "requests:none");
}

#[test]
fn placeholder_shows_for_no_selection_entity_selection_and_unsupported_views() {
    let mut app = start_probe();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-placeholder").unwrap();
    assert_eq!(
        text_of(&app, "id:fidelity-placeholder"),
        "Select track",
        "the standard placeholder copy"
    );
    assert!(
        app.screen()
            .matches("text:Select a track to read its Fidelity report.")
            .unwrap_or(false),
        "the placeholder shows the shared hint"
    );
    // The Fidelity pane is per-Track: it carries no library-wide pass
    // action and never submits one.
    assert_eq!(
        app.screen()
            .count("id:fidelity-placeholder-start")
            .unwrap_or(0),
        0,
        "the Fidelity placeholder carries no library-wide start pass"
    );
    read_log(&mut app, "probe-read-submitted", "submitted:none");

    app.press("id:probe-select-album").unwrap();
    app.wait_for("id:fidelity-placeholder").unwrap();
    assert_eq!(row_count(&app), 0, "an entity selection has no report");

    app.press("id:probe-select-alpha").unwrap();
    app.wait_for("id:fidelity-unanalyzed").unwrap();

    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app.wait_for("id:fidelity-placeholder").unwrap();
    assert_eq!(
        app.screen().count("id:fidelity-pane").unwrap(),
        1,
        "the pane stays mounted on an unsupported view"
    );
    app.press("id:rail-tab-library").unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("id:fidelity-unanalyzed").unwrap();
}

#[test]
fn removed_track_shows_the_empty_state_and_its_close_folds_the_pane() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();

    app.press("id:probe-select-removed").unwrap();
    app.wait_for("id:fidelity-removed").unwrap();
    wait_text(&mut app, "id:fidelity-track-title", "removed.wav");
    wait_text(&mut app, "id:fidelity-track-artist", "Track removed");
    let identity = bounds_of(&app, app.screen().id("id:fidelity-identity").unwrap());
    let removed = bounds_of(&app, app.screen().id("id:fidelity-removed").unwrap());
    assert!(
        identity.3 <= removed.1,
        "identity {identity:?} sits above removed {removed:?}"
    );
    app.wait_for("id:fidelity-removed >> text:Track removed")
        .unwrap();
    app.wait_for("id:fidelity-removed >> text:Track is no longer in the library.")
        .unwrap();
    assert_eq!(row_count(&app), 0);
    assert_eq!(
        app.screen()
            .count("id:fidelity-spectrogram-image")
            .unwrap_or(0),
        0
    );

    app.press("id:fidelity-removed-close").unwrap();
    app.wait_for_gone("id:fidelity-pane", Duration::from_secs(2))
        .unwrap();
    assert!(
        app.screen().selected("id:rail-tab-fidelity").unwrap(),
        "the close action folds the pane without switching the right tab"
    );
}

#[test]
fn fidelity_pane_is_per_track_and_carries_no_library_wide_controls() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();
    // The footer is gone: the report ends at the measurements disclosure.
    assert_eq!(
        app.screen().count("id:fidelity-footer").unwrap_or(0),
        0,
        "the report carries no footer"
    );
    assert_eq!(
        app.screen().count("id:fidelity-calibration").unwrap_or(0),
        0,
        "the report carries no visible calibration line"
    );
    // The Fidelity tab reports one Track's audio: the library-wide coverage
    // counts and the Flagged Tracks shortcut live on the Flagged Tracks pane.
    assert_eq!(
        app.screen()
            .count("id:fidelity-coverage-summary")
            .unwrap_or(0),
        0,
        "the Fidelity pane carries no library-wide coverage summary"
    );
    assert_eq!(
        app.screen().count("id:fidelity-open-flagged").unwrap_or(0),
        0,
        "the Fidelity pane carries no Flagged Tracks shortcut"
    );
    // The pane stays on its tab and submits nothing.
    assert!(app.screen().selected("id:rail-tab-fidelity").unwrap());
    read_log(&mut app, "probe-read-submitted", "submitted:none");
}

#[test]
fn spectrogram_axes_legend_scale_and_distribution_follow_the_spec() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.press("id:probe-serve-alpha").unwrap();
    app.wait_for("id:fidelity-spectrogram-image").unwrap();

    // Readable axes and legend. The pane keeps only the axis endpoints: the
    // max and min frequency labels and the time endpoints. The mid labels
    // stay in the enlarged popup.
    wait_text(&mut app, "id:fidelity-freq-max", "24 kHz");
    wait_text(&mut app, "id:fidelity-freq-min", "0 kHz");
    wait_text(&mut app, "id:fidelity-time-min", "0:00");
    wait_text(&mut app, "id:fidelity-time-max", "3:00");
    assert_eq!(
        app.screen().count("id:fidelity-freq-mid").unwrap_or(0),
        0,
        "the pane drops the mid frequency label"
    );
    assert_eq!(
        app.screen().count("id:fidelity-time-mid").unwrap_or(0),
        0,
        "the pane drops the mid time label"
    );
    wait_text(&mut app, "id:fidelity-legend-min", "-90 dBFS");
    wait_text(&mut app, "id:fidelity-legend-max", "0 dBFS");
    assert_eq!(
        app.screen().count("id:fidelity-legend-swatch").unwrap(),
        8,
        "the legend draws the ramp's eight stops"
    );
    // The legend no longer leads with the word Level: the ramp gains the
    // width, and the dBFS range is its accessible label and tooltip.
    assert!(
        !app.screen()
            .texts()
            .iter()
            .any(|text| text.trim() == "Level"),
        "the pane legend no longer leads with the word Level"
    );
    assert!(
        app.screen()
            .matches(&format!("label:{LEGEND_ARIA}"))
            .unwrap_or(false),
        "the legend carries its accessible label"
    );
    app.hover("id:fidelity-spectrogram-legend").unwrap();
    app.wait_for(&format!("id:fidelity-legend-tooltip >> text:{LEGEND_ARIA}"))
        .unwrap_or_else(|_| panic!("the legend's tooltip carries its dBFS range"));
    app.press("id:probe-select-alpha").unwrap();

    // The image is monochrome and scaled to the pane's inner width at a fixed
    // height; the pane frame stays 300 px.
    let image = app.screen().id("id:fidelity-spectrogram-image").unwrap();
    app.wait_for("label:/^Spectrogram from 0 kHz to 24 kHz over 3:00$/")
        .unwrap();
    let pane = bounds_of(&app, app.screen().id("id:fidelity-pane").unwrap());
    let chart = bounds_of(
        &app,
        app.screen().id("id:fidelity-spectrogram-chart").unwrap(),
    );
    let image_bounds = bounds_of(&app, image);
    assert!((pane.2 - pane.0 - tokens::INSPECTOR_WIDTH).abs() < 0.5);
    assert!(
        (image_bounds.3 - image_bounds.1 - tokens::FIDELITY_SPECTROGRAM_H).abs() < 1.5,
        "the image keeps its fixed display height"
    );
    assert!(
        (chart.2
            - chart.0
            - (tokens::INSPECTOR_WIDTH - tokens::BORDER_HAIRLINE - 2.0 * tokens::SPACE_LG))
            .abs()
            < 1.5,
        "the chart spans the pane's inner width: {chart:?} vs pane {pane:?}"
    );
    assert!(
        image_bounds.0 > pane.0 && (image_bounds.2 - chart.2).abs() < 1.5,
        "the image fills the chart's inner width up to its right edge"
    );
    assert!(
        image_bounds.2 - image_bounds.0 > 150.0,
        "the image fills the chart's remaining width"
    );

    // The loudness distribution lives inside the open measurements band:
    // 120 ordinary-view bars across -60..0, its caption on the chart's
    // tooltip, and no LRA wording or bracket.
    assert_eq!(
        app.screen().count("id:fidelity-histogram-bar").unwrap_or(0),
        0,
        "the default report paints no histogram"
    );
    expand_measurements(&mut app);
    assert_eq!(
        app.screen().count("id:fidelity-histogram-bar").unwrap(),
        120
    );
    wait_text(&mut app, "id:fidelity-histogram-min", "-60 LUFS");
    wait_text(&mut app, "id:fidelity-histogram-max", "0 LUFS");
    assert_eq!(
        app.screen()
            .count("id:fidelity-histogram-caption")
            .unwrap_or(0),
        0,
        "the caption is not a visible line"
    );
    app.hover("id:fidelity-histogram").unwrap();
    app.wait_for(&format!("id:fidelity-histogram-caption >> text:{CAPTION}"))
        .unwrap_or_else(|_| panic!("the histogram tooltip carries its caption"));
    app.press("id:probe-select-alpha").unwrap();
    let texts = app.screen().texts().join("\n");
    assert!(
        !texts.contains("LRA"),
        "the distribution is not labelled LRA and has no LRA bracket"
    );
    // The last bar is 20/20 of the field and the first is 5/20.
    let mut heights = Vec::with_capacity(120);
    for index in 0..120 {
        let id = app
            .screen()
            .id(&format!("id:fidelity-histogram-bar >> nth={index}"))
            .unwrap();
        let (_, y0, _, y1) = bounds_of(&app, id);
        heights.push(y1 - y0);
    }
    assert_eq!(heights.len(), 120);
    assert!(
        (heights[119] - tokens::FIDELITY_HISTOGRAM_H).abs() < 1.0,
        "the tallest bar fills the field"
    );
    assert!(
        (heights[0] - tokens::FIDELITY_HISTOGRAM_H / 4.0).abs() < 1.0,
        "the first bar reflects its count"
    );

    // The File row reads the Track's duration, not the inspection grid's.
    wait_value(&mut app, 2, "50.0 MB \u{b7} 3:00");
}

#[test]
fn the_data_area_stays_monochrome_in_every_palette_mode() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.press("id:probe-serve-alpha").unwrap();
    app.wait_for("id:fidelity-spectrogram-image").unwrap();
    // The histogram bars live inside the open measurements band.
    expand_measurements(&mut app);

    let modes: [(&str, &str, Palette); 4] = [
        ("probe-palette-dark", "dark", Palette::dark()),
        ("probe-palette-light", "light", Palette::light()),
        (
            "probe-palette-dark-hc",
            "high-contrast dark",
            Palette::dark().high_contrast(),
        ),
        (
            "probe-palette-light-hc",
            "high-contrast light",
            Palette::light().high_contrast(),
        ),
    ];
    for (button, name, palette) in modes {
        app.press(button).unwrap();
        // The legend swatch is the ramp's first stop and the bars use ink_2.
        let swatch = app
            .screen()
            .view_style("id:fidelity-legend-swatch >> nth=0")
            .unwrap()
            .unwrap();
        let expected = u32::from(spectrogram_ink(&palette, 0).to_rgb());
        assert_eq!(
            swatch.background_color,
            Some(expected),
            "{name}: the legend reads the palette's ink ramp"
        );
        let bar = app
            .screen()
            .view_style("id:fidelity-histogram-bar >> nth=0")
            .unwrap()
            .unwrap();
        let expected_bar = u32::from(palette.ink_2.to_rgb());
        assert_eq!(
            bar.background_color,
            Some(expected_bar),
            "{name}: the distribution uses ink, never amber or a status colour"
        );
        for forbidden in [
            palette.brand_primary,
            palette.warning,
            palette.success,
            palette.error,
            palette.info,
        ] {
            assert_ne!(
                swatch.background_color,
                Some(u32::from(forbidden.to_rgb())),
                "{name}: the data area never wears brand or status ink"
            );
            assert_ne!(
                bar.background_color,
                Some(u32::from(forbidden.to_rgb())),
                "{name}: the data area never wears brand or status ink"
            );
        }
    }
}

#[test]
fn inspector_loading_failure_and_result_states_keep_the_facts_visible() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-measurements-toggle").unwrap();
    wait_text(&mut app, "id:fidelity-measurements-count", "12 values");
    app.wait_for("id:fidelity-inspector-loading").unwrap();
    assert_eq!(
        row_count(&app),
        0,
        "the facts sit behind the disclosure, whose count proves they landed"
    );
    expand_measurements(&mut app);
    assert_eq!(row_count(&app), 12, "facts stay visible while loading");

    app.press("id:probe-serve-fail-alpha").unwrap();
    app.wait_for("id:fidelity-inspector-error").unwrap();
    wait_text(
        &mut app,
        "id:fidelity-inspector-error-reason",
        "Fidelity error: decode failed: bad frame",
    );
    assert_eq!(
        row_count(&app),
        12,
        "facts stay visible on inspector failure"
    );
    assert_eq!(
        app.screen()
            .count("id:fidelity-spectrogram-image")
            .unwrap_or(0),
        0
    );

    // An explicit inspect replaces the failure with a fresh loading state,
    // and the result replaces it with visuals.
    app.press("id:probe-inspect-alpha").unwrap();
    app.wait_for("id:fidelity-inspector-loading").unwrap();
    app.wait_for_gone("id:fidelity-inspector-error", Duration::from_secs(2))
        .unwrap();
    app.press("id:probe-serve-alpha").unwrap();
    app.wait_for("id:fidelity-spectrogram-image").unwrap();
    wait_text(&mut app, "id:fidelity-time-max", "3:00");
}

#[test]
fn a_new_inspection_replaces_the_old_and_stale_track_results_are_dropped() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-seed-ready-beta").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.press("id:probe-serve-alpha").unwrap();
    app.wait_for("id:fidelity-spectrogram-image").unwrap();
    wait_text(&mut app, "id:fidelity-time-max", "3:00");

    // A new inspection drops the old image while loading, then replaces it.
    // Its 400 s grid never drives the time axis: the Track's 3:00 stays.
    app.press("id:probe-inspect-alpha").unwrap();
    app.wait_for("id:fidelity-inspector-loading").unwrap();
    app.wait_for_gone("id:fidelity-spectrogram-image", Duration::from_secs(2))
        .unwrap();
    app.press("id:probe-serve-alpha-long").unwrap();
    app.wait_for("id:fidelity-spectrogram-image").unwrap();
    wait_text(&mut app, "id:fidelity-time-max", "3:00");
    assert_ne!(
        id_text(app.screen(), "id:fidelity-time-max").as_deref(),
        Some("6:40"),
        "the inspection grid's duration never reaches the time axis"
    );

    // Moving to Beta requests Beta; a result tagged Alpha is dropped.
    app.press("id:probe-select-beta").unwrap();
    wait_text(&mut app, "id:fidelity-track-title", "Probe Beta");
    app.wait_for("id:fidelity-inspector-loading").unwrap();
    app.wait_for_gone("id:fidelity-spectrogram-image", Duration::from_secs(2))
        .unwrap();
    app.press("id:probe-serve-alpha").unwrap();
    app.wait(Duration::from_millis(120)).unwrap();
    app.wait_for("id:fidelity-inspector-loading").unwrap();
    assert_eq!(
        app.screen()
            .count("id:fidelity-spectrogram-image")
            .unwrap_or(0),
        0,
        "a stale Track's result is dropped"
    );
    app.press("id:probe-serve-beta").unwrap();
    app.wait_for("id:fidelity-spectrogram-image").unwrap();
    wait_text(&mut app, "id:fidelity-time-max", "3:00");
    read_log(
        &mut app,
        "probe-read-requests",
        "requests:alpha.flac,alpha.flac,beta.mp3",
    );
}

#[test]
fn folding_leaving_fidelity_or_changing_track_drops_the_pair_and_re_requests() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-seed-ready-beta").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.press("id:probe-serve-alpha").unwrap();
    app.wait_for("id:fidelity-spectrogram-image").unwrap();

    // Folding the pane through its close drops the held pair; reopening asks
    // the inspector again and shows loading until the new result arrives.
    app.press("id:fidelity-close").unwrap();
    app.wait_for_gone("id:fidelity-pane", Duration::from_secs(2))
        .unwrap();
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.wait_for("id:fidelity-inspector-loading").unwrap();
    assert_eq!(
        app.screen()
            .count("id:fidelity-spectrogram-image")
            .unwrap_or(0),
        0,
        "the old pair was dropped on fold"
    );
    app.press("id:probe-serve-alpha").unwrap();
    app.wait_for("id:fidelity-spectrogram-image").unwrap();
    read_log(
        &mut app,
        "probe-read-requests",
        "requests:alpha.flac,alpha.flac",
    );

    // Leaving Fidelity for Properties drops the pair; returning re-requests.
    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.wait_for("id:fidelity-inspector-loading").unwrap();
    assert_eq!(
        app.screen()
            .count("id:fidelity-spectrogram-image")
            .unwrap_or(0),
        0
    );

    // Changing the selected Track drops the old pair at once and closes the
    // measurements disclosure, so the rows wait behind the toggle again.
    app.press("id:probe-select-beta").unwrap();
    wait_text(&mut app, "id:fidelity-track-title", "Probe Beta");
    app.wait_for("id:fidelity-measurements-toggle").unwrap();
    expand_measurements(&mut app);
    wait_value(
        &mut app,
        0,
        "FLAC \u{b7} 24-bit \u{b7} 96 kHz \u{b7} stereo",
    );
    app.wait_for("id:fidelity-inspector-loading").unwrap();
    assert_eq!(
        app.screen()
            .count("id:fidelity-spectrogram-image")
            .unwrap_or(0),
        0
    );
    app.press("id:probe-serve-alpha").unwrap();
    app.wait(Duration::from_millis(120)).unwrap();
    assert_eq!(
        app.screen()
            .count("id:fidelity-spectrogram-image")
            .unwrap_or(0),
        0,
        "a stale Track's result is dropped"
    );
    app.wait_for("id:fidelity-inspector-loading").unwrap();
    app.press("id:probe-serve-beta").unwrap();
    app.wait_for("id:fidelity-spectrogram-image").unwrap();
    wait_text(&mut app, "id:fidelity-time-max", "3:00");
    read_log(
        &mut app,
        "probe-read-requests",
        "requests:alpha.flac,alpha.flac,alpha.flac,beta.mp3",
    );
}

#[test]
fn the_maximum_grid_renders_and_keeps_the_image_bounded_to_the_pane() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.press("id:probe-serve-max-alpha").unwrap();
    app.wait_for("id:fidelity-spectrogram-image").unwrap();
    wait_text(&mut app, "id:fidelity-freq-max", "96 kHz");
    let pane = bounds_of(&app, app.screen().id("id:fidelity-pane").unwrap());
    let image = bounds_of(
        &app,
        app.screen().id("id:fidelity-spectrogram-image").unwrap(),
    );
    assert!(
        image.2 <= pane.2 + 0.5,
        "a 1024x256 grid never widens the 300 px pane"
    );
    assert!((pane.2 - pane.0 - tokens::INSPECTOR_WIDTH).abs() < 0.5);
}

#[test]
fn escape_folds_report_content_but_leaves_the_placeholder_open() {
    let mut app = start_probe();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-placeholder").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    assert_eq!(
        app.screen().count("id:fidelity-pane").unwrap(),
        1,
        "Escape never folds a placeholder-only pane"
    );

    // Unanalyzed content (a selected Track) is report content and folds.
    app.press("id:probe-select-alpha").unwrap();
    app.wait_for("id:fidelity-unanalyzed").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:fidelity-pane", Duration::from_secs(2))
        .unwrap();
    assert!(app.screen().selected("id:rail-tab-fidelity").unwrap());

    // Failed content also folds.
    app.press("id:probe-seed-failed-alpha").unwrap();
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-failed").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:fidelity-pane", Duration::from_secs(2))
        .unwrap();

    // Analyzing content also folds.
    app.press("id:probe-select-beta").unwrap();
    app.press("id:probe-analyze-beta").unwrap();
    app.wait_for("id:fidelity-analyzing").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:fidelity-pane", Duration::from_secs(2))
        .unwrap();
}

#[test]
fn a_stale_track_result_is_ignored_while_the_pane_is_folded_or_on_properties() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-inspector-loading").unwrap();
    // Queue a result, fold the pane before the pump can accept it.
    app.press("id:probe-serve-alpha").unwrap();
    app.press("id:fidelity-close").unwrap();
    app.wait_for_gone("id:fidelity-pane", Duration::from_secs(2))
        .unwrap();
    app.wait(Duration::from_millis(120)).unwrap();
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.wait_for("id:fidelity-inspector-loading").unwrap();
    assert_eq!(
        app.screen()
            .count("id:fidelity-spectrogram-image")
            .unwrap_or(0),
        0,
        "a result that arrived while folded is dropped"
    );
}

#[test]
fn pressing_the_spectrogram_opens_the_enlarged_popup_with_the_same_chart() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.press("id:probe-serve-alpha").unwrap();
    app.wait_for("id:fidelity-spectrogram-image").unwrap();

    assert_eq!(
        app.screen().count("id:spectrogram-popup").unwrap_or(0),
        0,
        "the popup stays closed until the chart is pressed"
    );
    let pane_image = bounds_of(
        &app,
        app.screen().id("id:fidelity-spectrogram-image").unwrap(),
    );

    app.press("id:fidelity-spectrogram-chart").unwrap();
    app.wait_for("id:spectrogram-popup").unwrap();
    app.wait_for("id:fidelity-spectrogram-popup-image").unwrap();

    // The popup names itself and carries a Close control that takes the
    // keyboard focus, like the two shell sheets.
    app.wait_for("id:spectrogram-popup >> text:SPECTROGRAM")
        .unwrap();
    let close = app.screen().id("id:spectrogram-popup-close").unwrap();
    app.wait_until(
        "the spectrogram popup's Close control takes the keyboard focus",
        Duration::from_secs(3),
        move |screen| {
            screen
                .commands()
                .iter()
                .any(|(id, command)| *id == close && *command == Command::Focus)
        },
    )
    .expect("focus starts inside the popup, on Close");

    // The same chart builder draws the enlarged copy: its axes, legend and
    // eight-stop ink ramp match the pane's, under the popup's own ids.
    wait_text(&mut app, "id:fidelity-popup-freq-max", "24 kHz");
    wait_text(&mut app, "id:fidelity-popup-freq-mid", "12 kHz");
    wait_text(&mut app, "id:fidelity-popup-freq-min", "0 kHz");
    wait_text(&mut app, "id:fidelity-popup-time-min", "0:00");
    wait_text(&mut app, "id:fidelity-popup-time-max", "3:00");
    wait_text(&mut app, "id:fidelity-popup-legend-min", "-90 dBFS");
    wait_text(&mut app, "id:fidelity-popup-legend-max", "0 dBFS");
    assert_eq!(
        app.screen()
            .count("id:fidelity-popup-legend-swatch")
            .unwrap(),
        8,
        "the enlarged legend draws the ramp's eight stops"
    );

    // The popup's card takes its own token size, the image box is taller
    // than the pane's 128 px chart, and the enlarged image is wider than the
    // pane's copy while the pane still holds its own chart underneath.
    let card = bounds_of(&app, app.screen().id("id:spectrogram-popup-card").unwrap());
    let popup_image = bounds_of(
        &app,
        app.screen()
            .id("id:fidelity-spectrogram-popup-image")
            .unwrap(),
    );
    assert!(
        (card.2 - card.0 - tokens::FIDELITY_SPECTROGRAM_POPUP_W).abs() < 0.5,
        "the popup card takes the popup width token: {card:?}"
    );
    assert!(
        (popup_image.3 - popup_image.1 - tokens::FIDELITY_SPECTROGRAM_POPUP_IMAGE_H).abs() < 1.5,
        "the popup image keeps its enlarged fixed height: {popup_image:?}"
    );
    assert!(
        popup_image.2 - popup_image.0 > pane_image.2 - pane_image.0,
        "the enlarged image is wider than the pane's chart"
    );
    assert_eq!(
        app.screen().count("id:fidelity-spectrogram-image").unwrap(),
        1,
        "the pane's own chart stays mounted under the popup"
    );
}

#[test]
fn the_spectrogram_popup_closes_on_escape_and_close_and_stands_down_global_keys() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.press("id:probe-serve-alpha").unwrap();
    app.wait_for("id:fidelity-spectrogram-image").unwrap();

    app.press("id:fidelity-spectrogram-chart").unwrap();
    app.wait_for("id:spectrogram-popup").unwrap();

    // While the popup covers the app, F1/`?` open nothing over it: only one
    // sheet is ever visible.
    app.press_key("f1").unwrap();
    app.settle();
    assert!(
        app.screen().id("id:shortcut-sheet").is_err(),
        "F1 is refused while the spectrogram popup is open"
    );
    app.press_key("shift+/").unwrap();
    app.settle();
    assert!(
        app.screen().id("id:shortcut-sheet").is_err(),
        "`?` is refused while the spectrogram popup is open"
    );

    // Escape closes only the popup: the Fidelity pane and its chart stay.
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:spectrogram-popup", Duration::from_secs(2))
        .expect("Escape closes the spectrogram popup");
    app.wait_for("id:fidelity-spectrogram-image").unwrap();
    assert!(
        app.screen().matches("id:fidelity-pane").unwrap_or(false),
        "Escape closes the popup before the pane behind it"
    );

    // Close dismisses it the same way, without folding the pane.
    app.press("id:fidelity-spectrogram-chart").unwrap();
    app.wait_for("id:spectrogram-popup").unwrap();
    app.press("id:spectrogram-popup-close").unwrap();
    app.wait_for_gone("id:spectrogram-popup", Duration::from_secs(2))
        .expect("the Close control closes the spectrogram popup");
    app.wait_for("id:fidelity-spectrogram-image").unwrap();
}

// --- Progressive disclosure: the summary band and the measurements band ----

#[test]
fn both_disclosures_start_collapsed_and_toggle_open_and_closed() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();

    // The default report: the summary band and the measurements row, with
    // neither disclosure open.
    wait_text(&mut app, "id:fidelity-flags-count", "1 flag");
    wait_text(
        &mut app,
        "id:fidelity-summary-line",
        "Clipped: 12 samples in 2 runs.",
    );
    assert!(measurements_collapsed(&app));
    assert_eq!(row_count(&app), 0, "no measured row is painted");
    assert_eq!(
        app.screen().count("id:fidelity-histogram-bar").unwrap_or(0),
        0,
        "the default report paints no histogram"
    );
    assert_eq!(
        app.screen()
            .count("id:fidelity-findings-expanded")
            .unwrap_or(0),
        0,
        "the findings disclosure starts collapsed"
    );
    assert_eq!(
        app.screen().count("id:fidelity-flag-line").unwrap_or(0),
        0,
        "no finding line is visible while collapsed"
    );

    // Opening the findings disclosure reveals the evidence; pressing again
    // closes it.
    app.press("id:fidelity-findings-toggle").unwrap();
    app.wait_for("id:fidelity-findings-expanded").unwrap();
    wait_text(
        &mut app,
        "id:fidelity-flag-line",
        "Clipped: 12 samples in 2 runs.",
    );
    app.press("id:fidelity-findings-toggle").unwrap();
    app.wait_for_gone("id:fidelity-findings-expanded", Duration::from_secs(2))
        .unwrap();
    assert_eq!(
        app.screen().count("id:fidelity-flag-line").unwrap_or(0),
        0,
        "collapsing the findings disclosure hides its lines"
    );

    // Opening the measurements disclosure reveals the rows and histogram;
    // pressing again closes it. The histogram rides on the inspector scene,
    // so serve one first — a new inspection closes the disclosures, so the
    // toggle press comes after.
    app.press("id:probe-serve-alpha").unwrap();
    app.wait_for("id:fidelity-spectrogram-image").unwrap();
    app.press("id:fidelity-measurements-toggle").unwrap();
    app.wait_for("id:fidelity-measurements").unwrap();
    assert_eq!(row_count(&app), 12, "the open band shows all twelve rows");
    assert_eq!(
        app.screen().count("id:fidelity-histogram-bar").unwrap(),
        120,
        "the histogram sits in the open measurements band"
    );
    app.press("id:fidelity-measurements-toggle").unwrap();
    app.wait_for_gone("id:fidelity-measurements", Duration::from_secs(2))
        .unwrap();
    assert_eq!(row_count(&app), 0, "collapsing hides the measured rows");
    assert_eq!(
        app.screen().count("id:fidelity-histogram-bar").unwrap_or(0),
        0,
        "collapsing hides the histogram"
    );
    wait_text(&mut app, "id:fidelity-measurements-count", "12 values");
}

#[test]
fn disclosure_state_resets_on_track_change_tab_leave_and_pane_fold() {
    let mut app = start_probe();
    app.press("id:probe-seed-ready-alpha").unwrap();
    app.press("id:probe-seed-ready-beta").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();

    // Expand both disclosures on Alpha.
    expand_measurements(&mut app);
    expand_findings(&mut app);
    assert_eq!(row_count(&app), 12);

    // A Track change closes both. The track row goes through the real
    // selection path, which drops the held visuals and closes the
    // disclosures.
    app.press("id:track-row >> nth=1").unwrap();
    wait_text(&mut app, "id:fidelity-track-title", "Probe Beta");
    app.wait_for("id:fidelity-measurements-toggle").unwrap();
    assert!(
        measurements_collapsed(&app),
        "the disclosure resets on a track change"
    );
    assert_eq!(
        app.screen()
            .count("id:fidelity-findings-expanded")
            .unwrap_or(0),
        0,
        "the findings disclosure resets on a track change"
    );

    // Expanding on Beta and leaving the tab closes both on return.
    expand_measurements(&mut app);
    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.wait_for("id:fidelity-measurements-toggle").unwrap();
    assert!(
        measurements_collapsed(&app),
        "the disclosure resets on a tab leave"
    );

    // Expanding and folding the pane closes both on reopen.
    expand_measurements(&mut app);
    app.press("id:fidelity-close").unwrap();
    app.wait_for_gone("id:fidelity-pane", Duration::from_secs(2))
        .unwrap();
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.wait_for("id:fidelity-measurements-toggle").unwrap();
    assert!(
        measurements_collapsed(&app),
        "the disclosure resets on a pane fold"
    );
    assert_eq!(row_count(&app), 0);
}

#[test]
fn the_summary_sentence_matches_the_shared_formatter_and_measurements_stay_clean() {
    // Two findings: the summary band leads with the first sentence, the
    // same sentence the Properties Flags row reads, and the expanded rows
    // render clean so no alert is painted twice.
    let mut app = start_probe();
    app.press("id:probe-seed-clipped-mismatch-alpha").unwrap();
    app.press("id:probe-select-alpha").unwrap();
    open_fidelity(&mut app);
    app.wait_for("id:fidelity-report").unwrap();
    wait_text(
        &mut app,
        "id:fidelity-summary-line",
        "Clipped: 12 samples in 2 runs.",
    );
    assert_eq!(
        app.screen().count("id:fidelity-flag-marker").unwrap_or(0),
        1,
        "the summary band owns the only alert marker"
    );

    // The expanded measurements band renders every flagged row clean.
    expand_measurements(&mut app);
    assert_eq!(
        app.screen()
            .count("id:fidelity-measurements >> id:fidelity-flag-marker")
            .unwrap_or(0),
        0,
        "flagged rows render clean inside the measurements band"
    );
    assert_eq!(
        app.screen().count("id:fidelity-flag-marker").unwrap_or(0),
        1,
        "the summary band owns the only alert marker in the whole report"
    );
}
