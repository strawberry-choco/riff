//! Fidelity: the second tab in the right tool rail and the 300 px report
//! pane it shares with Properties. This slice installs the pane shell: the
//! fixed Properties header height, the muted `FIDELITY` label at the left,
//! the 24 px close control at the right, and the scrolling body.
//!
//! The report body shows one Track's identity, the findings block with one
//! line per finding from the shared sentence formatter (the Properties
//! `Flags` row's wording, so the surfaces cannot drift), measured rows with
//! short definition tooltips, a still monochrome spectrogram with kHz/time
//! axes and a level legend, the 120-bar short-term loudness distribution with
//! its caption, and the footer. A Track with no current Passport follows the
//! selection with `Not analyzed` and never submits analysis on its own; the
//! explicit-open seam ([`inspect_track`] and [`analyze_track`]) selects the
//! Track, activates the Fidelity tab, unfolds the pane and triggers analysis
//! only when required.

use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;
use riff_backend::app::store::{FidelityFacts, FidelityStatus, TrackFidelity};
use riff_backend::app::views::TrackFidelityRead;
use riff_backend::app::{Finding, finding_sentence};
use riff_backend::domain::TrackId;
use riff_backend::domain::messages::{CommonKey, DetailMessage, ShellKey};

use crate::bridge::UiModel;
use crate::bridge::fidelity::{
    FidelitySceneView, drop_visuals, request_inspection, submit_analysis,
};
use crate::bridge::state::{FidelityAnalysisView, FidelityInspectView, UiState};
use crate::components::{button, empty_state, time};
use crate::i18n::error_text;
use crate::model::RightTab;
use crate::screens::fidelity_shared::{self, FidelityRow, FidelityRowIds, NO_FLAGS_NOTE};
use crate::theme::Palette;
use crate::theme::icons::Icon;
use crate::theme::palette::{SPECTROGRAM_LEGEND_STOPS, spectrogram_ink};
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

/// The exact caption under the 120-bar loudness distribution.
pub(crate) const HISTOGRAM_CAPTION: &str =
    "3 s short-term loudness, 100 ms grid; values below -60 LUFS in the first bin";
/// The exact footer under every resolved Track report.
pub(crate) const FOOTER_COPY: &str =
    "Measurements describe this file's audio. riff never changes your files.";

/// The Fidelity pane: the shared 300 px in-flow column mounted beside the
/// stage whenever the right pane is open and Fidelity is the active tab.
pub fn pane(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .w(px(tokens::INSPECTOR_WIDTH))
        .flex_col()
        .border_l(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().line)
        .bg(move || palette.get().surface)
        .test_id("fidelity-pane")
        .child(header(model, state))
        .child(
            view()
                .flex_1()
                .flex_col()
                .test_id("fidelity-body")
                .child(dynamic(move || body(model, state).into_element())),
        )
}

/// Whether the Fidelity pane shows report content right now, so Escape may
/// fold it. Any selected Track on a supported view shows report content or
/// the removed-Track empty state; only the no-selection, entity-selection
/// and unsupported-view `Select track` placeholder is placeholder-only and
/// stays open on Escape. Failed, analyzing, unanalyzed and inspector
/// failure/loading states are report content and fold.
pub(crate) fn shows_report(_model: Stored<UiModel>, state: UiState) -> bool {
    crate::screens::inspector::supports_right_pane(state) && state.selection.get().is_some()
}

/// Select a Track, activate the Fidelity tab, unfold the right pane, and
/// persist the layout. A current Passport shows immediately and requests the
/// inspector data; a stale or missing Passport counts as unanalyzed and
/// submits a targeted analysis; a failed Passport shows its stored reason
/// with no automatic retry. Ticket 09's `Inspect Fidelity` entry point calls
/// this seam.
pub fn inspect_track(model: Stored<UiModel>, state: UiState, track_id: TrackId) {
    crate::components::track_row::select_track(model, track_id.clone());
    state.right_tab.set(RightTab::Fidelity);
    state.properties_open.set(true);
    crate::shell::tool_tabs::persist_layout(model, state);

    let (exists, read) = model.with(|m| {
        let exists = m.rt.session_views.selected_track(&track_id).is_some();
        let read = m.rt.session_views.track_fidelity(&track_id);
        (exists, read)
    });
    if !exists {
        state.fidelity_analysis.set(FidelityAnalysisView::Idle);
        drop_visuals(model, state);
        state.fidelity_inspect.set(FidelityInspectView::Idle);
        return;
    }
    let Some(TrackFidelityRead { row, .. }) = read else {
        // No current Passport, including a stale-version row: analyze, show
        // the analyzing state, and let the row landing request the inspector.
        submit_analysis(model, state, track_id);
        return;
    };
    match (row.status, row.facts.is_some()) {
        (FidelityStatus::Failed, _) | (FidelityStatus::Ready | FidelityStatus::Silent, false) => {
            // Show the stored failure reason; never retry automatically.
            state.fidelity_analysis.set(FidelityAnalysisView::Idle);
            drop_visuals(model, state);
            state.fidelity_inspect.set(FidelityInspectView::Idle);
        }
        (FidelityStatus::Ready | FidelityStatus::Silent, true) => {
            // Facts show immediately; request fresh inspector data.
            state.fidelity_analysis.set(FidelityAnalysisView::Idle);
            request_inspection(model, state, track_id);
        }
    }
}

/// Select a Track, activate the Fidelity tab, unfold the right pane, and
/// unconditionally submit a targeted analysis, showing the analyzing state
/// until the new row lands or the report settles. Ticket 09's
/// `Analyze Fidelity` entry point calls this seam.
pub fn analyze_track(model: Stored<UiModel>, state: UiState, track_id: TrackId) {
    crate::components::track_row::select_track(model, track_id.clone());
    state.right_tab.set(RightTab::Fidelity);
    state.properties_open.set(true);
    crate::shell::tool_tabs::persist_layout(model, state);
    submit_analysis(model, state, track_id);
}

/// The body: the `Select track` placeholder, the removed-Track empty state,
/// or the report body for the selected Track.
fn body(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    // Every read below is tracked so a selection, navigation, revision,
    // palette or pane-state move repaints the body.
    let supported = crate::screens::inspector::supports_right_pane(state);
    let selection = state.selection.get();
    let analysis = state.fidelity_analysis.get();
    let inspect = state.fidelity_inspect.get();
    let _ = state.fidelity_visual_rev.get();
    let _ = state.library_revision.get();
    let _ = state.fidelity_revision.get();
    if !supported {
        return placeholder(palette).into_element();
    }
    let Some(id) = selection else {
        return placeholder(palette).into_element();
    };
    let (track, read, scene) = model.with(|m| {
        let track = m.rt.session_views.selected_track(&id);
        let read = track
            .as_ref()
            .and_then(|track| m.rt.session_views.track_fidelity(&track.id));
        let scene = m.fidelity_visuals.scene_view_for(&id);
        (track, read, scene)
    });
    let Some(track) = track else {
        return removed_state(model, state, palette).into_element();
    };

    let title = track.metadata.display_title(&track.file_path);
    let artist = track.metadata.display_artist();
    let track_id = track.id.clone();
    let analyzing = matches!(
        &analysis,
        FidelityAnalysisView::Pending { track_id, .. } if track_id == &track.id
    );
    let analysis_failure = match &analysis {
        FidelityAnalysisView::Failed { track_id, message } if track_id == &track.id => {
            Some(error_text(message))
        }
        _ => None,
    };
    let duration = scene.as_ref().map(|scene| scene.duration_secs);
    // The findings the shared rules derive for the selected Track, when the
    // read seam serves a current Passport: one line per finding between the
    // identity block and the measured rows, never over them. The sentences
    // format once per render from the borrowed findings; the rate converts
    // truncation frame counts, and only a facts-carrying row can hold them.
    let flags = read.as_ref().map(|read| {
        let sample_rate_hz = read.row.facts.as_ref().map_or(0, |facts| facts.sample_rate);
        flags_block(palette, &read.findings, sample_rate_hz).into_element()
    });
    let content: AnyElement = if analyzing {
        analyzing_block(palette).into_element()
    } else if let Some(TrackFidelityRead { row, .. }) = read {
        let TrackFidelity {
            status,
            facts,
            error,
            source_len,
            ..
        } = row;
        match (status, facts) {
            (FidelityStatus::Ready | FidelityStatus::Silent, Some(facts)) => {
                let rows = if status == FidelityStatus::Ready {
                    ready_rows(&facts, source_len, duration)
                } else {
                    silent_rows(&facts, source_len, duration)
                };
                let visuals = visuals_body(palette, &track_id, &inspect, scene);
                view()
                    .flex_col()
                    .gap(px(tokens::SPACE_LG))
                    .child(rows_section(palette, rows))
                    .child(visuals)
                    .into_element()
            }
            (FidelityStatus::Failed, _) => {
                let reason = error.filter(|reason| !reason.is_empty()).map_or_else(
                    || "Analysis failed".to_owned(),
                    |detail| error_text(&DetailMessage::new(CommonKey::FidelityError, detail)),
                );
                unanalyzed_or_failed_block(palette, Some(reason)).into_element()
            }
            _ => unanalyzed_or_failed_block(
                palette,
                Some("Analysis did not return facts".to_owned()),
            )
            .into_element(),
        }
    } else if let Some(reason) = analysis_failure {
        unanalyzed_or_failed_block(palette, Some(reason)).into_element()
    } else {
        unanalyzed_or_failed_block(palette, None).into_element()
    };

    scroll()
        .flex_1()
        .flex_col()
        .p(px(tokens::SPACE_LG))
        .gap(px(tokens::SPACE_LG))
        .test_id("fidelity-report")
        .child(identity(palette, title, artist))
        .children(flags)
        .child(content)
        .child(footer(palette))
        .into_element()
}

/// The fixed-height header: the muted `FIDELITY` label at the left, the
/// dense `Analyze` action beside it while a Track is selected, and the
/// shared right-pane close control at the right. The height matches the
/// Properties header so switching tabs never shifts the body.
fn header(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    let kind = view()
        .flex_row()
        .items_center()
        .flex_1()
        .gap(px(tokens::SPACE_MD))
        .child(
            text("FIDELITY")
                .flex_1()
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("fidelity-kind"),
        )
        .child(analyze_action(model, state));
    crate::screens::inspector::right_pane_header(
        model,
        state,
        "fidelity-header",
        kind,
        "fidelity-close",
        ShellKey::InspectorCloseFidelity,
    )
}

/// The header's `Analyze` action: submits a targeted analysis for the
/// currently selected Track. Shown only while the pane resolves a selected
/// Track on a supported view, so the placeholder, entity-selection,
/// unsupported-view and removed-Track states carry no action.
fn analyze_action(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    when(
        move || selected_track_present(model, state),
        move || {
            button::text(
                palette,
                "fidelity-analyze",
                "Analyze Fidelity",
                "Analyze",
                button::Weight::Secondary,
                button::Density::Dense,
                move || {
                    if let Some(id) = state.selection.get_untracked() {
                        submit_analysis(model, state, id);
                    }
                },
            )
        },
    )
}

/// Whether the pane resolves a selected Track on a supported view right now.
/// Reads the Library generation so a removed or added Track re-evaluates the
/// action's visibility.
fn selected_track_present(model: Stored<UiModel>, state: UiState) -> bool {
    let _ = state.library_revision.get();
    if !crate::screens::inspector::supports_right_pane(state) {
        return false;
    }
    let Some(id) = state.selection.get() else {
        return false;
    };
    model.with(|m| m.rt.session_views.selected_track(&id).is_some())
}

/// The placeholder body: the single centered 12 px Smoke `Select track`
/// label, with no glyph, hint or action.
fn placeholder(palette: Signal<Palette>) -> impl IntoElement {
    view().flex_1().items_center().justify_center().child(
        text("Select track")
            .role_label()
            .text_color(move || palette.get().ink_3)
            .test_id("fidelity-placeholder"),
    )
}

/// The removed-Track empty state: the shared empty-state visuals with a
/// close action that folds the right pane through the same persisted state
/// as the header close.
fn removed_state(
    model: Stored<UiModel>,
    state: UiState,
    palette: Signal<Palette>,
) -> impl IntoElement {
    view()
        .flex_1()
        .flex_col()
        .p(px(tokens::SPACE_LG))
        .test_id("fidelity-removed")
        .child(empty_state::state_with_action_glyph(
            palette,
            Icon::Music,
            "Track removed",
            || "Track is no longer in the library.".to_owned(),
            move || {
                button::text(
                    palette,
                    "fidelity-removed-close",
                    "Close Fidelity",
                    "Close",
                    button::Weight::Secondary,
                    button::Density::Dense,
                    move || crate::screens::inspector::close(model, state),
                )
                .into_element()
            },
        ))
}

/// The Track identity: title over artist.
fn identity(palette: Signal<Palette>, title: String, artist: String) -> impl IntoElement {
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .test_id("fidelity-identity")
        .child(
            text(move || title.clone())
                .role_headline()
                .test_id("fidelity-track-title"),
        )
        .child(
            text(move || artist.clone())
                .role_body()
                .text_color(move || palette.get().ink_2)
                .test_id("fidelity-track-artist"),
        )
}

/// The test ids the Fidelity pane rows carry.
const PANE_ROW_IDS: FidelityRowIds = FidelityRowIds {
    row: "fidelity-row",
    label: "fidelity-row-label",
    value: "fidelity-row-value",
    tooltip: "fidelity-row-tooltip",
};

fn rows_section(palette: Signal<Palette>, rows: Vec<FidelityRow>) -> impl IntoElement {
    view()
        .flex_col()
        .gap(px(tokens::SPACE_MD))
        .test_id("fidelity-rows")
        .children(
            rows.into_iter()
                .map(move |row| fidelity_shared::row(palette, row, PANE_ROW_IDS)),
        )
}

fn ready_rows(facts: &FidelityFacts, source_len: u64, duration: Option<f32>) -> Vec<FidelityRow> {
    vec![
        format_row(facts),
        loudness_row(facts),
        true_peak_row(facts),
        loudness_range_row(facts),
        peak_to_loudness_row(facts),
        clipping_row(facts),
        bandwidth_row(facts),
        effective_bit_depth_row(facts),
        integrity_row(facts),
        file_row(source_len, duration),
    ]
}

fn silent_rows(facts: &FidelityFacts, source_len: u64, duration: Option<f32>) -> Vec<FidelityRow> {
    vec![
        format_row(facts),
        integrity_row(facts),
        file_row(source_len, duration),
    ]
}

fn format_row(facts: &FidelityFacts) -> FidelityRow {
    let value = fidelity_shared::format_facts(facts);
    FidelityRow {
        label: "Format".to_owned(),
        value,
        muted: false,
        tooltip: "Codec, declared bit depth, lossy bitrate, sample rate and channels.".to_owned(),
    }
}

fn loudness_row(facts: &FidelityFacts) -> FidelityRow {
    measured_row(
        "Loudness",
        facts.loudness_lufs.map(|value| format!("{value:.1} LUFS")),
        "Integrated loudness (BS.1770-4 gated) in LUFS.",
    )
}

fn true_peak_row(facts: &FidelityFacts) -> FidelityRow {
    measured_row(
        "True peak",
        facts.true_peak_dbtp.map(|value| format!("{value:.1} dBTP")),
        "Maximum true peak across channels in dBTP.",
    )
}

fn loudness_range_row(facts: &FidelityFacts) -> FidelityRow {
    measured_row(
        "Loudness range",
        facts
            .loudness_range_lu
            .map(|value| format!("{value:.1} LU")),
        "Loudness range in LU; not dynamic range or crest factor.",
    )
}

fn peak_to_loudness_row(facts: &FidelityFacts) -> FidelityRow {
    measured_row(
        "Peak to loudness",
        facts.plr_lu.map(|value| format!("{value:.1} LU")),
        "True peak minus integrated loudness, in LU.",
    )
}

fn clipping_row(facts: &FidelityFacts) -> FidelityRow {
    if !facts.codec.is_lossless() {
        return FidelityRow {
            label: "Clipping".to_owned(),
            value: "Not applicable".to_owned(),
            muted: true,
            tooltip: "Samples at or above full scale and runs of three or more clipped samples; lossless codecs only.".to_owned(),
        };
    }
    let samples = if facts.clipped_samples == 1 {
        "1 sample".to_owned()
    } else {
        format!("{} samples", facts.clipped_samples)
    };
    let runs = if facts.clipped_runs == 1 {
        "1 run".to_owned()
    } else {
        format!("{} runs", facts.clipped_runs)
    };
    FidelityRow {
        label: "Clipping".to_owned(),
        value: format!("{samples}, {runs}"),
        muted: false,
        tooltip: "Samples at or above full scale and runs of three or more clipped samples; lossless codecs only.".to_owned(),
    }
}

fn bandwidth_row(facts: &FidelityFacts) -> FidelityRow {
    measured_row(
        "Bandwidth",
        facts
            .bandwidth_hz
            .map(|hz| format!("{:.1} kHz", hz / 1000.0)),
        "Highest frequency within 60 dB of the average spectrum peak.",
    )
}

fn effective_bit_depth_row(facts: &FidelityFacts) -> FidelityRow {
    measured_row(
        "Effective bit depth",
        facts.effective_bit_depth.map(|bits| format!("{bits}-bit")),
        "Bit depth the decoded samples actually use.",
    )
}

fn integrity_row(facts: &FidelityFacts) -> FidelityRow {
    let (value, muted) = fidelity_shared::integrity_words(facts.integrity);
    FidelityRow {
        label: "Integrity".to_owned(),
        value: value.to_owned(),
        muted,
        tooltip: "Container checksum result for the decoded audio.".to_owned(),
    }
}

fn file_row(source_len: u64, duration: Option<f32>) -> FidelityRow {
    let size = format_bytes(source_len);
    let length = duration.map_or_else(|| "Not measured".to_owned(), time::total);
    FidelityRow {
        label: "File size and duration".to_owned(),
        value: format!("{size} \u{b7} {length}"),
        muted: false,
        tooltip: "Source file size and decoded audio length.".to_owned(),
    }
}

fn measured_row(
    label: &'static str,
    value: Option<String>,
    definition: &'static str,
) -> FidelityRow {
    match value {
        Some(value) => FidelityRow {
            label: label.to_owned(),
            value,
            muted: false,
            tooltip: definition.to_owned(),
        },
        None => FidelityRow {
            label: label.to_owned(),
            value: "Not measured".to_owned(),
            muted: true,
            tooltip: definition.to_owned(),
        },
    }
}

/// A byte count as a compact human-readable size.
fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    const GIB: u64 = MIB * 1024;
    if bytes >= GIB {
        return scaled_bytes(bytes, GIB, "GB");
    }
    if bytes >= MIB {
        return scaled_bytes(bytes, MIB, "MB");
    }
    if bytes >= KIB {
        return scaled_bytes(bytes, KIB, "KB");
    }
    if bytes == 1 {
        "1 byte".to_owned()
    } else {
        format!("{bytes} bytes")
    }
}

fn scaled_bytes(bytes: u64, unit: u64, suffix: &str) -> String {
    let whole = bytes / unit;
    let tenth = (bytes % unit) * 10 / unit;
    format!("{whole}.{tenth} {suffix}")
}

/// The visual parts: inspector loading, failure, or the spectrogram and
/// loudness distribution from the held inspection. Facts stay above.
fn visuals_body(
    palette: Signal<Palette>,
    track_id: &TrackId,
    inspect: &FidelityInspectView,
    scene: Option<FidelitySceneView>,
) -> AnyElement {
    match inspect {
        FidelityInspectView::Failed {
            track_id: failed_id,
            message,
        } if failed_id == track_id => inspector_error(palette, message.clone()).into_element(),
        FidelityInspectView::Ready { track_id: ready_id } if ready_id == track_id => match scene {
            Some(FidelitySceneView {
                image,
                max_frequency_hz,
                duration_secs,
                histogram,
                ..
            }) => view()
                .flex_col()
                .gap(px(tokens::SPACE_LG))
                .w_full()
                .child(spectrogram_section(
                    palette,
                    image,
                    max_frequency_hz,
                    duration_secs,
                ))
                .child(loudness_distribution(palette, histogram))
                .into_element(),
            None => inspector_loading(palette).into_element(),
        },
        _ => inspector_loading(palette).into_element(),
    }
}

fn inspector_loading(palette: Signal<Palette>) -> impl IntoElement {
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .w_full()
        .test_id("fidelity-inspector-loading")
        .child(
            text("Loading spectrogram\u{2026}")
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
        .child(
            text("The measured facts stay readable while the visual parts load.")
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
}

fn inspector_error(palette: Signal<Palette>, message: DetailMessage) -> impl IntoElement {
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .w_full()
        .test_id("fidelity-inspector-error")
        .child(
            text("Visual parts unavailable")
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
        .child(
            text(move || error_text(&message))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("fidelity-inspector-error-reason"),
        )
}

/// The still spectrogram: the monochrome image scaled to the pane's inner
/// width, a kHz frequency axis on the left (0 to Nyquist), a time axis along
/// the bottom (0 to duration) and the level legend. No cursor or marker.
#[allow(
    clippy::too_many_lines,
    reason = "one spectrogram chart: image, kHz axis, time axis and level legend in one layout"
)]
fn spectrogram_section(
    palette: Signal<Palette>,
    image_src: ImageSrc,
    max_frequency_hz: u32,
    duration_secs: f32,
) -> impl IntoElement {
    let max_label = fidelity_shared::format_sample_rate(max_frequency_hz);
    let mid_label = fidelity_shared::format_sample_rate(max_frequency_hz / 2);
    let duration_label = time::total(duration_secs);
    let mid_time = time::total(duration_secs / 2.0);
    let accessible = format!("Spectrogram from 0 kHz to {max_label} over {duration_label}");
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .w_full()
        .test_id("fidelity-spectrogram")
        .child(
            text("SPECTROGRAM")
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .w_full()
                .test_id("fidelity-spectrogram-chart")
                .child(
                    view()
                        .w(px(tokens::FIDELITY_AXIS_W))
                        .h(px(tokens::FIDELITY_SPECTROGRAM_H))
                        .flex_col()
                        .justify_between()
                        .items_end()
                        .test_id("fidelity-spectrogram-frequency-axis")
                        .child(axis_label(palette, max_label, "fidelity-freq-max"))
                        .child(axis_label(palette, mid_label, "fidelity-freq-mid"))
                        .child(axis_label(palette, "0 kHz".to_owned(), "fidelity-freq-min")),
                )
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(tokens::FIDELITY_SPECTROGRAM_H))
                        .rounded(px(tokens::RADIUS_XS))
                        .overflow_hidden()
                        .test_id("fidelity-spectrogram-frame")
                        .child(
                            image(image_src)
                                .w_full()
                                .h_full()
                                .role(AccessibilityRole::Image)
                                .label(accessible)
                                .test_id("fidelity-spectrogram-image"),
                        ),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .w_full()
                .test_id("fidelity-spectrogram-time-axis")
                .child(view().w(px(tokens::FIDELITY_AXIS_W)))
                .child(
                    view()
                        .flex_1()
                        .flex_row()
                        .justify_between()
                        .child(axis_readout(
                            palette,
                            "0:00".to_owned(),
                            "fidelity-time-min",
                        ))
                        .child(axis_readout(palette, mid_time, "fidelity-time-mid"))
                        .child(axis_readout(palette, duration_label, "fidelity-time-max")),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .w_full()
                .test_id("fidelity-spectrogram-legend")
                .child(
                    text("Level")
                        .role_label()
                        .text_color(move || palette.get().ink_3),
                )
                .child(
                    text("-90 dBFS")
                        .role_label()
                        .text_color(move || palette.get().ink_3)
                        .test_id("fidelity-legend-min"),
                )
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(tokens::FIDELITY_LEGEND_H))
                        .flex_row()
                        .rounded(px(tokens::RADIUS_XS))
                        .overflow_hidden()
                        .test_id("fidelity-legend-ramp")
                        .children(SPECTROGRAM_LEGEND_STOPS.into_iter().map(move |value| {
                            view()
                                .flex_1()
                                .h_full()
                                .bg(move || spectrogram_ink(&palette.get(), value))
                                .test_id("fidelity-legend-swatch")
                        })),
                )
                .child(
                    text("0 dBFS")
                        .role_label()
                        .text_color(move || palette.get().ink_3)
                        .test_id("fidelity-legend-max"),
                ),
        )
}

fn axis_label(palette: Signal<Palette>, line: String, id: &'static str) -> impl IntoElement {
    text(move || line.clone())
        .role_label()
        .text_color(move || palette.get().ink_3)
        .test_id(id)
}

fn axis_readout(palette: Signal<Palette>, line: String, id: &'static str) -> impl IntoElement {
    text(move || line.clone())
        .role_readout()
        .text_color(move || palette.get().ink_3)
        .test_id(id)
}

/// The 120-bar short-term loudness distribution: ordinary views over
/// -60..0 LUFS, not labelled LRA and with no LRA bracket.
fn loudness_distribution(
    palette: Signal<Palette>,
    histogram: std::sync::Arc<[u16]>,
) -> impl IntoElement {
    let max_count = histogram.iter().copied().max().unwrap_or(0).max(1);
    let heights: Vec<f32> = histogram
        .iter()
        .map(|count| {
            (tokens::FIDELITY_HISTOGRAM_H * (f32::from(*count) / f32::from(max_count)))
                .max(tokens::BORDER_HAIRLINE)
        })
        .collect();
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .w_full()
        .accessible(true)
        .label("Short-term loudness distribution from -60 to 0 LUFS")
        .test_id("fidelity-histogram")
        .child(
            text("LOUDNESS DISTRIBUTION")
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
        .child(
            view()
                .w_full()
                .h(px(tokens::FIDELITY_HISTOGRAM_H))
                .flex_row()
                .items_end()
                .gap(px(tokens::FIDELITY_HISTOGRAM_GAP))
                .test_id("fidelity-histogram-bars")
                .children(heights.into_iter().map(move |height| {
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(height))
                        .bg(move || palette.get().ink_2)
                        .test_id("fidelity-histogram-bar")
                })),
        )
        .child(
            view()
                .flex_row()
                .justify_between()
                .w_full()
                .child(
                    text("-60 LUFS")
                        .role_readout()
                        .text_color(move || palette.get().ink_3)
                        .test_id("fidelity-histogram-min"),
                )
                .child(
                    text("0 LUFS")
                        .role_readout()
                        .text_color(move || palette.get().ink_3)
                        .test_id("fidelity-histogram-max"),
                ),
        )
        .child(
            text(HISTOGRAM_CAPTION)
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("fidelity-histogram-caption"),
        )
}

fn analyzing_block(palette: Signal<Palette>) -> impl IntoElement {
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .test_id("fidelity-analyzing")
        .child(
            text("Analyzing\u{2026}")
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
        .child(
            text("Measuring this track's audio for its Fidelity report.")
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
}

/// The findings block between the identity block and the measured rows: one
/// line per finding through the one shared sentence formatter, or the
/// `No flags found` note. Facts in ink, never amber or a status colour; no
/// action button, no cutoff marker on the spectrogram. A stored Failed row
/// carries its one `Unreadable` finding, so the sentence is the pane's
/// evidence voice under the failed state block.
fn flags_block(
    palette: Signal<Palette>,
    findings: &[Finding],
    sample_rate_hz: u32,
) -> impl IntoElement {
    if findings.is_empty() {
        view()
            .flex_col()
            .gap(px(tokens::SPACE_XS))
            .test_id("fidelity-flags")
            .child(
                text("No flags found")
                    .role_body()
                    .text_color(move || palette.get().ink_2)
                    .test_id("fidelity-flags-none"),
            )
            .child(
                text(NO_FLAGS_NOTE)
                    .role_label()
                    .text_color(move || palette.get().ink_3)
                    .test_id("fidelity-flags-note"),
            )
    } else {
        view()
            .flex_col()
            .gap(px(tokens::SPACE_XS))
            .test_id("fidelity-flags")
            .children(
                findings
                    .iter()
                    .map(|finding| {
                        text(finding_sentence(finding, sample_rate_hz))
                            .role_body()
                            .text_color(move || palette.get().ink)
                            .test_id("fidelity-flag-line")
                    })
                    .collect::<Vec<_>>(),
            )
    }
}

/// The unanalyzed block, or the failed block with its reason: the sentence
/// the shared formatter spells (`Could not analyze this file. <reason>`) is
/// the Flags row's tooltip wording, so the surfaces cannot drift.
fn unanalyzed_or_failed_block(
    palette: Signal<Palette>,
    reason: Option<String>,
) -> impl IntoElement {
    match reason {
        None => view()
            .flex_col()
            .gap(px(tokens::SPACE_XS))
            .test_id("fidelity-unanalyzed")
            .child(
                text("Not analyzed")
                    .role_body()
                    .text_color(move || palette.get().ink_2),
            )
            .child(
                text("No Fidelity Passport has been recorded for this track.")
                    .role_label()
                    .text_color(move || palette.get().ink_3),
            ),
        Some(reason) => view()
            .flex_col()
            .gap(px(tokens::SPACE_XS))
            .test_id("fidelity-failed")
            .child(
                text("Could not analyze")
                    .role_body()
                    .text_color(move || palette.get().ink_2),
            )
            .child(
                text(move || reason.clone())
                    .role_label()
                    .text_color(move || palette.get().ink_3)
                    .test_id("fidelity-failed-reason"),
            ),
    }
}

fn footer(palette: Signal<Palette>) -> impl IntoElement {
    text(FOOTER_COPY)
        .role_label()
        .text_color(move || palette.get().ink_3)
        .test_id("fidelity-footer")
}
