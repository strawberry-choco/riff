//! Fidelity: the second tab in the right tool rail and the 300 px report
//! pane it shares with Properties. This slice installs the pane shell: the
//! fixed Properties header height, the muted `FIDELITY` label at the left,
//! the 24 px close control at the right, and the scrolling body.
//!
//! The report body is a stack of full-width bands at the pane's inner width,
//! separated by hairlines: the Track's identity, the summary band (the
//! finding count and the first finding's sentence, with the findings' own
//! evidence behind the `Why these flags?` disclosure), the still monochrome
//! spectrogram with kHz/time axes and a level legend, and the `Measurements`
//! disclosure (the measured rows with their short definition tooltips, the
//! 120-bar short-term loudness distribution and its caption). The finding
//! sentences come from the shared sentence formatter (the Properties `Flags`
//! row's wording, so the surfaces cannot drift), and the finding emphasis
//! is painted once, in the summary band. A Track with no current Passport
//! follows the selection with `Not analyzed` and never submits analysis on
//! its own; the explicit-open seam ([`inspect_track`] and [`analyze_track`])
//! selects the Track, activates the Fidelity tab, unfolds the pane and
//! triggers analysis only when required.
//!
//! Pressing the pane's spectrogram chart opens [`spectrogram_popup`], an
//! enlarged copy of the same chart in the shared shell sheet seam's modal
//! card; Escape, its Close control, the platform's modal dismissal or a
//! vanished held scene closes it without folding the pane.

use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;
use riff_backend::app::store::FidelityStatus;
use riff_backend::app::views::TrackFidelityRead;
use riff_backend::domain::TrackId;
use riff_backend::domain::messages::{
    CommonKey, DetailMessage, FidelityKey, MenusKey, Message, ShellKey,
};

use crate::fidelity_shared::{
    self, FidelityRow, FidelityRowId, FidelityRowIds, FindingLine, FlagsView,
};
use riff_gui_bridge::UiModel;
use riff_gui_bridge::fidelity::{
    FidelitySceneView, drop_visuals, request_inspection, submit_analysis,
};
use riff_gui_bridge::state::{FidelityAnalysisView, FidelityInspectView, UiState};
use riff_gui_components::{button, empty_state, time};
use riff_gui_model::RightTab;
use riff_gui_model::i18n::{error_text, tr, tr_args, tr_plural};
use riff_gui_theme::Palette;
use riff_gui_theme::icons::{Icon, icon};
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::palette::{SPECTROGRAM_LEGEND_STOPS, spectrogram_ink};
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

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
pub fn shows_report(_model: Stored<UiModel>, state: UiState) -> bool {
    crate::inspector::supports_right_pane(state) && state.selection.get().is_some()
}

/// Select a Track, activate the Fidelity tab, unfold the right pane, and
/// persist the layout. A current Passport shows immediately and requests the
/// inspector data; a stale or missing Passport counts as unanalyzed and
/// submits a targeted analysis; a failed Passport shows its stored reason
/// with no automatic retry. Ticket 09's `Inspect Fidelity` entry point calls
/// this seam.
pub fn inspect_track(model: Stored<UiModel>, state: UiState, track_id: TrackId) {
    riff_gui_bridge::rows::select_track(model, track_id.clone());
    state.right_tab.set(RightTab::Fidelity);
    state.properties_open.set(true);
    riff_gui_shell::tool_tabs::persist_layout(model, state);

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
    riff_gui_bridge::rows::select_track(model, track_id.clone());
    state.right_tab.set(RightTab::Fidelity);
    state.properties_open.set(true);
    riff_gui_shell::tool_tabs::persist_layout(model, state);
    submit_analysis(model, state, track_id);
}

/// The body: the `Select track` placeholder, the removed-Track empty state,
/// or the report body for the selected Track.
#[allow(
    clippy::too_many_lines,
    reason = "one state dispatch over the placeholder, removed track and report content"
)]
fn body(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    // Every read below is tracked so a selection, navigation, revision,
    // palette or pane-state move repaints the body.
    let supported = crate::inspector::supports_right_pane(state);
    let selection = state.selection.get();
    let analysis = state.fidelity_analysis.get();
    let inspect = state.fidelity_inspect.get();
    let _ = state.fidelity_visual_rev.get();
    let _ = state.library_revision.get();
    let _ = state.fidelity_revision.get();
    if !supported {
        return placeholder(state).into_element();
    }
    let Some(id) = selection else {
        return placeholder(state).into_element();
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
        let display_name = removed_display_name(&id);
        return scroll()
            .flex_1()
            .flex_col()
            .p(px(tokens::SPACE_LG))
            .gap(px(tokens::SPACE_LG))
            .test_id("fidelity-report")
            .child(identity(
                palette,
                display_name,
                tr(FidelityKey::RemovedTitle),
            ))
            .child(removed_state(model, state, palette))
            .into_element();
    };

    let title = track.metadata.display_title(&track.file_path);
    let artist = track.metadata.display_artist();
    let track_id = track.id.clone();
    let track_duration = track.duration;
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
    let content: AnyElement = if analyzing {
        analyzing_block(palette).into_element()
    } else if let Some(TrackFidelityRead { row, findings }) = read {
        match (row.status, row.facts.as_ref()) {
            (FidelityStatus::Ready | FidelityStatus::Silent, Some(facts)) => {
                let row_model = fidelity_shared::rows_for(&row, &findings, track_duration);
                let flags_view =
                    fidelity_shared::flags_for(row_model.status, &row_model.flags, Some(facts));
                let visuals = visuals_body(
                    model,
                    state,
                    palette,
                    &track_id,
                    &inspect,
                    scene.clone(),
                    track_duration.map(|duration| duration.as_secs_f32()),
                );
                view()
                    .flex_col()
                    .gap(px(tokens::SPACE_LG))
                    .child(hairline(palette))
                    .child(summary_band(state, palette, flags_view))
                    .child(hairline(palette))
                    .child(visuals)
                    .child(hairline(palette))
                    .child(measurements_band(state, palette, row_model.rows, scene))
                    .into_element()
            }
            (FidelityStatus::Failed, _) => {
                let reason = row
                    .error
                    .as_deref()
                    .filter(|reason| !reason.is_empty())
                    .map_or_else(
                        || tr(ShellKey::InspectorAnalysisFailed),
                        |detail| error_text(&DetailMessage::new(CommonKey::FidelityError, detail)),
                    );
                unanalyzed_or_failed_block(
                    palette,
                    Some(reason),
                    Some(retry_action(model, state, track_id.clone())),
                )
            }
            _ => unanalyzed_or_failed_block(palette, None, None),
        }
    } else if let Some(reason) = analysis_failure {
        unanalyzed_or_failed_block(
            palette,
            Some(reason),
            Some(retry_action(model, state, track_id.clone())),
        )
    } else {
        unanalyzed_or_failed_block(palette, None, None)
    };

    scroll()
        .flex_1()
        .flex_col()
        .p(px(tokens::SPACE_LG))
        .gap(px(tokens::SPACE_LG))
        .test_id("fidelity-report")
        .child(identity(palette, title, artist))
        .child(content)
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
            text(tr(ShellKey::InspectorFidelity))
                .flex_1()
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("fidelity-kind"),
        )
        .child(analyze_action(model, state));
    crate::inspector::right_pane_header(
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
                tr(MenusKey::ItemAnalyzeFidelity),
                tr(FidelityKey::ActionAnalyzeShort),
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
    if !crate::inspector::supports_right_pane(state) {
        return false;
    }
    let Some(id) = state.selection.get() else {
        return false;
    };
    model.with(|m| m.rt.session_views.selected_track(&id).is_some())
}

/// The placeholder body: the shared glyph, `Select track` title and hint.
/// The Fidelity pane is per-Track, so it carries no library-wide action.
fn placeholder(state: UiState) -> impl IntoElement {
    fidelity_shared::placeholder(state.palette, "fidelity-placeholder", None)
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
        .test_id("fidelity-removed")
        .child(empty_state::state_with_action_glyph(
            palette,
            Icon::Music,
            tr(FidelityKey::RemovedTitle),
            || tr(FidelityKey::RemovedHint),
            move || {
                button::text(
                    palette,
                    "fidelity-removed-close",
                    tr(ShellKey::InspectorCloseFidelity),
                    tr(ShellKey::ShortcutsCloseButton),
                    button::Weight::Secondary,
                    button::Density::Dense,
                    move || crate::inspector::close(model, state),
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

/// The measurements band: the `Measurements` disclosure row over the rows
/// it reveals. Collapsed, the band is one full-width row carrying the count
/// of measured values; open, it shows the file facts group and the audio
/// facts group over the single-column row anatomy, then the loudness
/// distribution with its caption in a tooltip.
fn measurements_band(
    state: UiState,
    palette: Signal<Palette>,
    rows: Vec<FidelityRow>,
    scene: Option<FidelitySceneView>,
) -> impl IntoElement {
    let count = rows.len() as u64;
    let expanded = state.fidelity_measurements_expanded;
    let count_text = tr_plural(FidelityKey::MeasurementsValues, count, &[]);
    view()
        .flex_col()
        .gap(px(tokens::SPACE_MD))
        .w_full()
        .child(riff_gui_theme::ring::tab_ring(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_XS))
                .w_full()
                .p(px(tokens::SPACE_XS))
                .rounded(px(tokens::RADIUS_SM))
                .on_press(move || expanded.update(|open| *open = !*open))
                .label(tr(FidelityKey::MeasurementsTitle))
                .hover_wash()
                .hover(move |s| s.bg(move || palette.get().row_hover))
                .test_id("fidelity-measurements-toggle")
                .tooltip(
                    crate::inspector::bubble(
                        palette,
                        "fidelity-measurements-tooltip",
                        tr(FidelityKey::MeasurementsCalibration),
                    )
                    .into_element(),
                )
                .child(
                    text(tr(FidelityKey::MeasurementsTitle))
                        .flex_1()
                        .role_label()
                        .text_color(move || palette.get().ink_3),
                )
                .child(
                    text(count_text)
                        .role_label()
                        .text_color(move || palette.get().ink_3)
                        .test_id("fidelity-measurements-count"),
                )
                .child(chevron(palette, expanded, "fidelity-measurements-chevron")),
            palette,
        ))
        .child(dynamic(move || {
            if expanded.get() {
                measurements_expanded(palette, rows.clone(), scene.clone()).into_element()
            } else {
                view().into_element()
            }
        }))
}

/// The measurements' open content: the file facts, then the audio facts,
/// then the loudness distribution. Every row renders clean — the summary
/// band owns the finding emphasis, so a flagged measurement is never
/// painted twice.
fn measurements_expanded(
    palette: Signal<Palette>,
    rows: Vec<FidelityRow>,
    scene: Option<FidelitySceneView>,
) -> impl IntoElement {
    let (file_rows, audio_rows): (Vec<FidelityRow>, Vec<FidelityRow>) =
        rows.into_iter().partition(|row| {
            matches!(
                row.id,
                FidelityRowId::Format | FidelityRowId::Integrity | FidelityRowId::File
            )
        });
    view()
        .flex_col()
        .gap(px(tokens::SPACE_LG))
        .w_full()
        .test_id("fidelity-measurements")
        .child(measurements_group(
            palette,
            FidelityKey::MeasurementsFile,
            "fidelity-measurements-file",
            file_rows,
        ))
        .children((!audio_rows.is_empty()).then(|| {
            measurements_group(
                palette,
                FidelityKey::MeasurementsAudio,
                "fidelity-measurements-audio",
                audio_rows,
            )
            .into_element()
        }))
        .children(scene.map(|scene| loudness_distribution(palette, scene.histogram)))
}

/// One measurements group: a 12 px section label over its rows, each row
/// painted clean. `SPACE_MD` gaps the rows inside the group; the caller
/// spaces groups by `SPACE_LG`.
fn measurements_group(
    palette: Signal<Palette>,
    title: FidelityKey,
    group_id: &'static str,
    rows: Vec<FidelityRow>,
) -> impl IntoElement {
    view()
        .flex_col()
        .gap(px(tokens::SPACE_MD))
        .w_full()
        .test_id(group_id)
        .child(
            text(tr(title))
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
        .child(rows_section(palette, rows))
}

/// The measured rows: the single-column row anatomy over the pane's ids.
/// Every row renders clean — the summary band owns the finding emphasis,
/// so the measurements never paint the alert marker or the finding ink.
fn rows_section(palette: Signal<Palette>, rows: Vec<FidelityRow>) -> impl IntoElement {
    view()
        .flex_col()
        .gap(px(tokens::SPACE_MD))
        .w_full()
        .test_id("fidelity-rows")
        .children(rows.into_iter().map(move |mut row| {
            row.finding = fidelity_shared::FindingState::Clean;
            fidelity_shared::row(palette, row, PANE_ROW_IDS)
        }))
}

/// The hairline between two of the report's full-width bands.
fn hairline(palette: Signal<Palette>) -> impl IntoElement {
    view()
        .w_full()
        .h(px(tokens::BORDER_HAIRLINE))
        .bg(move || palette.get().line)
}

/// The removed Track's display name: the selected path's last component,
/// falling back to the whole id when it has none.
fn removed_display_name(id: &TrackId) -> String {
    id.0.rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .map_or_else(|| id.0.clone(), str::to_owned)
}

/// The visual parts: the inspector's loading or failure block, or the
/// spectrogram from the held inspection. The loading and failure blocks
/// occupy the spectrogram band, so the band never collapses under them.
#[allow(
    clippy::too_many_arguments,
    reason = "one pass-through of the pane's model, state and held inspection to the chart"
)]
fn visuals_body(
    model: Stored<UiModel>,
    state: UiState,
    palette: Signal<Palette>,
    track_id: &TrackId,
    inspect: &FidelityInspectView,
    scene: Option<FidelitySceneView>,
    duration: Option<f32>,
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
                ..
            }) => spectrogram_section(
                palette,
                image,
                max_frequency_hz,
                duration,
                SpectrogramLayout::pane(model, state),
            )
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
            text(tr(FidelityKey::VisualLoading))
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
        .child(
            text(tr(FidelityKey::VisualLoadingNote))
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
}

fn inspector_error(palette: Signal<Palette>, message: Message) -> impl IntoElement {
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .w_full()
        .test_id("fidelity-inspector-error")
        .child(
            text(tr(FidelityKey::VisualUnavailable))
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
        .child(
            text(move || riff_gui_bridge::toasts::message_text(&message))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("fidelity-inspector-error-reason"),
        )
}

/// The test ids one spectrogram chart carries: the pane's compact chart and
/// the enlarged popup's chart draw the same builder, each with its own ids
/// so the two never collide in the headless tree.
struct SpectrogramIds {
    section: &'static str,
    chart: &'static str,
    frequency_axis: &'static str,
    freq_max: &'static str,
    freq_mid: &'static str,
    freq_min: &'static str,
    frame: &'static str,
    image: &'static str,
    time_axis: &'static str,
    time_min: &'static str,
    time_mid: &'static str,
    time_max: &'static str,
    legend: &'static str,
    legend_min: &'static str,
    legend_ramp: &'static str,
    legend_swatch: &'static str,
    legend_max: &'static str,
    legend_tooltip: &'static str,
}

/// The pane's chart ids, carried since the first Fidelity pane.
static PANE_SPECTROGRAM_IDS: SpectrogramIds = SpectrogramIds {
    section: "fidelity-spectrogram",
    chart: "fidelity-spectrogram-chart",
    frequency_axis: "fidelity-spectrogram-frequency-axis",
    freq_max: "fidelity-freq-max",
    freq_mid: "fidelity-freq-mid",
    freq_min: "fidelity-freq-min",
    frame: "fidelity-spectrogram-frame",
    image: "fidelity-spectrogram-image",
    time_axis: "fidelity-spectrogram-time-axis",
    time_min: "fidelity-time-min",
    time_mid: "fidelity-time-mid",
    time_max: "fidelity-time-max",
    legend: "fidelity-spectrogram-legend",
    legend_min: "fidelity-legend-min",
    legend_ramp: "fidelity-legend-ramp",
    legend_swatch: "fidelity-legend-swatch",
    legend_max: "fidelity-legend-max",
    legend_tooltip: "fidelity-legend-tooltip",
};

/// The enlarged popup's chart ids.
static POPUP_SPECTROGRAM_IDS: SpectrogramIds = SpectrogramIds {
    section: "fidelity-spectrogram-popup",
    chart: "fidelity-spectrogram-popup-chart",
    frequency_axis: "fidelity-spectrogram-popup-frequency-axis",
    freq_max: "fidelity-popup-freq-max",
    freq_mid: "fidelity-popup-freq-mid",
    freq_min: "fidelity-popup-freq-min",
    frame: "fidelity-spectrogram-popup-frame",
    image: "fidelity-spectrogram-popup-image",
    time_axis: "fidelity-spectrogram-popup-time-axis",
    time_min: "fidelity-popup-time-min",
    time_mid: "fidelity-popup-time-mid",
    time_max: "fidelity-popup-time-max",
    legend: "fidelity-spectrogram-popup-legend",
    legend_min: "fidelity-popup-legend-min",
    legend_ramp: "fidelity-popup-legend-ramp",
    legend_swatch: "fidelity-popup-legend-swatch",
    legend_max: "fidelity-popup-legend-max",
    legend_tooltip: "fidelity-popup-legend-tooltip",
};

/// Which surface draws a spectrogram chart: the pane's compact chart or the
/// enlarged popup's chart. Axes, labels and the ink legend are one builder;
/// the height, the ids, the section's own label and the press affordance
/// differ.
#[derive(Clone, Copy)]
struct SpectrogramLayout {
    ids: &'static SpectrogramIds,
    /// Height of the image box and its frequency-axis column.
    height: f32,
    /// Whether the section prints its own `SPECTROGRAM` label above the
    /// chart (the pane does; the popup's header already names it).
    titled: bool,
    /// Whether the axes keep only their endpoint labels (the pane does, to
    /// give the image its width; the popup keeps every label).
    quiet_axes: bool,
    /// The model and state pressing the chart hands to [`open_spectrogram`];
    /// `None` for the popup's own chart, which is not another opener.
    opener: Option<(Stored<UiModel>, UiState)>,
}

impl SpectrogramLayout {
    /// The pane's compact chart: labelled, [`tokens::FIDELITY_SPECTROGRAM_H`]
    /// tall, and pressing it opens the enlarged popup.
    fn pane(model: Stored<UiModel>, state: UiState) -> Self {
        Self {
            ids: &PANE_SPECTROGRAM_IDS,
            height: tokens::FIDELITY_SPECTROGRAM_H,
            titled: true,
            quiet_axes: true,
            opener: Some((model, state)),
        }
    }

    /// The popup's enlarged chart: taller, named by the popup's header, and
    /// not another opener.
    fn popup() -> Self {
        Self {
            ids: &POPUP_SPECTROGRAM_IDS,
            height: tokens::FIDELITY_SPECTROGRAM_POPUP_IMAGE_H,
            titled: false,
            quiet_axes: false,
            opener: None,
        }
    }
}

/// The still spectrogram: the monochrome image scaled to the surface's inner
/// width, a kHz frequency axis on the left (0 to Nyquist), a time axis along
/// the bottom (0 to duration) and the level legend. No cursor, zoom or
/// marker. One builder draws the pane's compact chart and the enlarged
/// popup's chart; only the pane's chart takes presses, and pressing it opens
/// the popup.
#[allow(
    clippy::too_many_lines,
    reason = "one spectrogram chart: image, kHz axis, time axis and level legend in one layout"
)]
fn spectrogram_section(
    palette: Signal<Palette>,
    image_src: ImageSrc,
    max_frequency_hz: u32,
    duration: Option<f32>,
    layout: SpectrogramLayout,
) -> impl IntoElement {
    let SpectrogramLayout {
        ids,
        height,
        titled,
        quiet_axes,
        opener,
    } = layout;
    let max_label = fidelity_shared::format_sample_rate(max_frequency_hz);
    let mid_label = fidelity_shared::format_sample_rate(max_frequency_hz / 2);
    let duration_label = duration.map_or_else(|| tr(ShellKey::InspectorNotMeasured), time::total);
    let mid_time = duration.map_or_else(|| "0:00".to_owned(), |secs| time::total(secs / 2.0));
    let accessible = tr_args(
        FidelityKey::VisualSpectrogramAria,
        &[
            ("max", max_label.clone()),
            ("duration", duration_label.clone()),
        ],
    );
    let chart = view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .w_full()
        .test_id(ids.chart)
        .child(
            view()
                .w(px(tokens::FIDELITY_AXIS_W))
                .h(px(height))
                .flex_col()
                .justify_between()
                .items_end()
                .test_id(ids.frequency_axis)
                .child(axis_label(palette, max_label, ids.freq_max))
                .children(
                    (!quiet_axes)
                        .then(|| axis_label(palette, mid_label, ids.freq_mid).into_element()),
                )
                .child(axis_label(
                    palette,
                    tr_args(ShellKey::InspectorKhz, &[("value", "0".to_owned())]),
                    ids.freq_min,
                )),
        )
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .h(px(height))
                .rounded(px(tokens::RADIUS_XS))
                .overflow_hidden()
                .test_id(ids.frame)
                .child(
                    image(image_src)
                        .w_full()
                        .h_full()
                        .role(AccessibilityRole::Image)
                        .label(accessible)
                        .test_id(ids.image),
                ),
        );
    let chart = match opener {
        Some((model, state)) => riff_gui_theme::ring::tab_ring(
            chart
                .on_press(move || open_spectrogram(model, state))
                .label(tr(FidelityKey::VisualSpectrogramOpen))
                .hover_wash()
                .hover(move |s| s.bg(move || palette.get().row_hover))
                .rounded(px(tokens::RADIUS_XS)),
            palette,
        ),
        None => chart,
    };
    let mut section = view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .w_full()
        .test_id(ids.section);
    if titled {
        section = section.child(
            text(tr(FidelityKey::VisualSpectrogram))
                .role_label()
                .text_color(move || palette.get().ink_3),
        );
    }
    section
        .child(chart)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .w_full()
                .test_id(ids.time_axis)
                .child(view().w(px(tokens::FIDELITY_AXIS_W)))
                .child(
                    view()
                        .flex_1()
                        .flex_row()
                        .justify_between()
                        .child(axis_readout(palette, "0:00".to_owned(), ids.time_min))
                        .children(
                            (!quiet_axes).then(|| {
                                axis_readout(palette, mid_time, ids.time_mid).into_element()
                            }),
                        )
                        .child(axis_readout(palette, duration_label, ids.time_max)),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .w_full()
                .test_id(ids.legend)
                .label(tr(FidelityKey::VisualLegendAria))
                .tooltip(
                    crate::inspector::bubble(
                        palette,
                        ids.legend_tooltip,
                        tr(FidelityKey::VisualLegendAria),
                    )
                    .into_element(),
                )
                .child(
                    text("-90 dBFS")
                        .role_label()
                        .text_color(move || palette.get().ink_3)
                        .test_id(ids.legend_min),
                )
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(tokens::FIDELITY_LEGEND_H))
                        .flex_row()
                        .rounded(px(tokens::RADIUS_XS))
                        .overflow_hidden()
                        .test_id(ids.legend_ramp)
                        .children(SPECTROGRAM_LEGEND_STOPS.into_iter().map(move |value| {
                            view()
                                .flex_1()
                                .h_full()
                                .bg(move || spectrogram_ink(&palette.get(), value))
                                .test_id(ids.legend_swatch)
                        })),
                )
                .child(
                    text("0 dBFS")
                        .role_label()
                        .text_color(move || palette.get().ink_3)
                        .test_id(ids.legend_max),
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

/// Whether the enlarged spectrogram popup covers the app. Written only by
/// [`open_spectrogram`] and [`dismiss_spectrogram`]: the pane chart's press,
/// the Escape layer and the dialog's own cancel all go through those two.
pub(crate) fn is_spectrogram_open(state: UiState) -> bool {
    state.spectrogram_popup.get_untracked()
}

/// Open the enlarged spectrogram popup for the selected Track's held
/// inspection. The one-sheet rule refuses while another shell sheet covers
/// the app, and nothing opens when no rendered scene exists for the
/// selection (there is no chart to enlarge).
pub(crate) fn open_spectrogram(model: Stored<UiModel>, state: UiState) {
    if state.spectrogram_popup.get_untracked()
        || riff_gui_shell::sheet::is_open(state)
        || riff_gui_shell::license_sheet::is_open(state)
        || crate::inspector::is_cover_open(state)
    {
        return;
    }
    let has_scene = state
        .selection
        .get_untracked()
        .is_some_and(|id| model.with(|m| m.fidelity_visuals.scene_view_for(&id).is_some()));
    if !has_scene {
        return;
    }
    riff_gui_shell::sheet_seam::open(state.spectrogram_popup, state.spectrogram_popup_focus);
}

/// Close the popup; true when it was open, so the Escape dispatcher knows
/// whether this layer consumed the key.
pub fn dismiss_spectrogram(state: UiState) -> bool {
    riff_gui_shell::sheet_seam::dismiss(state.spectrogram_popup)
}

/// The enlarged spectrogram popup, mounted once by the shell beside the two
/// shell sheets. It shares their seam — the `dialog()` modal, the focus
/// clock on Close, Escape's `on_cancel` and the reduced-motion switch — and
/// carries a card sized for the 1024 x 256 grid. The body draws the same
/// chart builder the pane draws, at the popup's height and with the popup's
/// ids, so axes and the ink legend cannot drift between the two.
pub fn spectrogram_popup(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    // A held scene that disappears under an open popup — the pane folds,
    // the right tab leaves Fidelity, the selection moves, a new inspection
    // replaces the held one — closes the popup rather than stranding an
    // empty modal over the app.
    effect(move || {
        if !state.spectrogram_popup.get() {
            return;
        }
        let _ = state.fidelity_visual_rev.get();
        let _ = state.library_revision.get();
        let held = state
            .selection
            .get()
            .is_some_and(|id| model.with(|m| m.fidelity_visuals.scene_view_for(&id).is_some()));
        if !held {
            dismiss_spectrogram(state);
        }
    });
    riff_gui_shell::sheet_seam::mount(
        state.spectrogram_popup,
        state.spectrogram_popup_focus,
        state.palette,
        riff_gui_shell::sheet_seam::Mount {
            id: "spectrogram-popup",
            card_id: "spectrogram-popup-card",
            body_id: "spectrogram-popup-body",
            close_id: "spectrogram-popup-close",
            label: || tr(FidelityKey::VisualSpectrogram),
            close_label: || tr(FidelityKey::VisualSpectrogramClose),
            close_text: || tr(FidelityKey::VisualSpectrogramCloseButton),
            note: None,
            width: tokens::FIDELITY_SPECTROGRAM_POPUP_W,
            height: tokens::FIDELITY_SPECTROGRAM_POPUP_H,
        },
        move |palette| spectrogram_popup_body(model, state, palette),
    )
}

/// The popup's body: the enlarged chart for the selected Track's held
/// inspection, or nothing while the effect above closes a vanished scene.
fn spectrogram_popup_body(
    model: Stored<UiModel>,
    state: UiState,
    palette: Signal<Palette>,
) -> Vec<AnyElement> {
    let _ = state.fidelity_visual_rev.get();
    let _ = state.fidelity_revision.get();
    let Some(id) = state.selection.get() else {
        return Vec::new();
    };
    let (scene, duration) = model.with(|m| {
        let scene = m.fidelity_visuals.scene_view_for(&id);
        let duration =
            m.rt.session_views
                .selected_track(&id)
                .and_then(|track| track.duration)
                .map(|duration| duration.as_secs_f32());
        (scene, duration)
    });
    let Some(scene) = scene else {
        return Vec::new();
    };
    vec![
        spectrogram_section(
            palette,
            scene.image,
            scene.max_frequency_hz,
            duration,
            SpectrogramLayout::popup(),
        )
        .into_element(),
    ]
}

/// The 120-bar short-term loudness distribution: ordinary views over
/// -60..0 LUFS, not labelled LRA and with no LRA bracket. Its caption rides
/// on the chart as a tooltip rather than a visible line, so the expanded
/// measurements band stays dense.
fn loudness_distribution(
    palette: Signal<Palette>,
    histogram: std::sync::Arc<[u16]>,
) -> impl IntoElement {
    let max_count = histogram.iter().copied().max().unwrap_or(0).max(1);
    let heights: Vec<Option<f32>> = histogram
        .iter()
        .map(|count| {
            (*count > 0)
                .then(|| tokens::FIDELITY_HISTOGRAM_H * (f32::from(*count) / f32::from(max_count)))
        })
        .collect();
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .w_full()
        .accessible(true)
        .label(tr(FidelityKey::VisualDistributionAria))
        .test_id("fidelity-histogram")
        .tooltip(
            crate::inspector::bubble(
                palette,
                "fidelity-histogram-caption",
                tr(FidelityKey::VisualHistogramCaption),
            )
            .into_element(),
        )
        .child(
            text(tr(FidelityKey::VisualDistribution))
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
                    match height {
                        Some(height) => view()
                            .flex_1()
                            .min_w(px(0.0))
                            .h(px(height))
                            .bg(move || palette.get().ink_2)
                            .test_id("fidelity-histogram-bar")
                            .into_element(),
                        // An empty bin paints nothing: no background, only a
                        // hairline layout slot so the 120-bar structure and the
                        // empty-bin count stay stable.
                        None => view()
                            .flex_1()
                            .min_w(px(0.0))
                            .h(px(tokens::BORDER_HAIRLINE))
                            .test_id("fidelity-histogram-bar")
                            .into_element(),
                    }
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
}

fn analyzing_block(palette: Signal<Palette>) -> impl IntoElement {
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .test_id("fidelity-analyzing")
        .child(
            text(tr(FidelityKey::StateAnalyzing))
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
        .child(
            text(tr(FidelityKey::StateAnalyzingNote))
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
}

/// The summary band: the report's verdict-free answer, painted once. A
/// clean facts row carries the no-flags line and the one muted caveat; a
/// facts row with findings carries the finding count with an alert marker
/// in the finding ink, the first finding's sentence as the plain-language
/// answer, and the `Why these flags?` disclosure that opens the findings'
/// own evidence. A failed row never reaches this band.
fn summary_band(state: UiState, palette: Signal<Palette>, flags: FlagsView) -> AnyElement {
    match flags {
        FlagsView::None => view().into_element(),
        FlagsView::Clean { abstention } => view()
            .flex_col()
            .gap(px(tokens::SPACE_XS))
            .test_id("fidelity-flags")
            .child(
                text(tr(FidelityKey::FlagsNone))
                    .role_body()
                    .text_color(move || palette.get().ink)
                    .test_id("fidelity-flags-none"),
            )
            .child(
                text(tr(ShellKey::InspectorNoFlagsNote))
                    .role_label()
                    .text_color(move || palette.get().ink_3)
                    .test_id("fidelity-flags-note"),
            )
            .children(abstention.map(|note| {
                text(move || note.clone())
                    .role_label()
                    .text_color(move || palette.get().ink_2)
                    .test_id("fidelity-flags-abstention")
                    .into_element()
            }))
            .into_element(),
        FlagsView::Findings(lines) => {
            let count = lines.len() as u64;
            let first = lines.first().map(|line| line.sentence.clone());
            view()
                .flex_col()
                .gap(px(tokens::SPACE_SM))
                .test_id("fidelity-flags")
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(tokens::SPACE_XS))
                        .child(
                            view()
                                .w(px(tokens::ICON_MICRO))
                                .h(px(tokens::ICON_MICRO))
                                .flex_shrink_0()
                                .test_id("fidelity-flag-marker")
                                .child(icon(Icon::TriangleAlert, tokens::ICON_MICRO, move || {
                                    palette.get().finding_ink
                                })),
                        )
                        .child(
                            text(tr_plural(ShellKey::InspectorFlagsCount, count, &[]))
                                .role_body()
                                .text_color(move || palette.get().finding_ink)
                                .test_id("fidelity-flags-count"),
                        ),
                )
                .children(first.map(|sentence| {
                    text(move || sentence.clone())
                        .role_body()
                        .text_color(move || palette.get().ink)
                        .test_id("fidelity-summary-line")
                        .into_element()
                }))
                .child(findings_toggle(state, palette))
                .child(dynamic(move || {
                    if state.fidelity_findings_expanded.get() {
                        findings_expanded(palette, lines.clone()).into_element()
                    } else {
                        view().into_element()
                    }
                }))
                .into_element()
        }
    }
}

/// The `Why these flags?` disclosure row: a full-width pressable row that
/// opens the findings' own evidence beneath the summary band.
fn findings_toggle(state: UiState, palette: Signal<Palette>) -> impl IntoElement {
    let expanded = state.fidelity_findings_expanded;
    riff_gui_theme::ring::tab_ring(
        view()
            .flex_row()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .w_full()
            .p(px(tokens::SPACE_XS))
            .rounded(px(tokens::RADIUS_SM))
            .on_press(move || expanded.update(|open| *open = !*open))
            .label(tr(FidelityKey::SummaryWhyFlags))
            .hover_wash()
            .hover(move |s| s.bg(move || palette.get().row_hover))
            .test_id("fidelity-findings-toggle")
            .child(
                text(tr(FidelityKey::SummaryWhyFlags))
                    .flex_1()
                    .role_label()
                    .text_color(move || palette.get().ink_3),
            )
            .child(chevron(palette, expanded, "fidelity-findings-chevron")),
        palette,
    )
}

/// The findings' own evidence beneath the open disclosure: one column, one
/// finding at a time — the plain sentence first, then the detail, the rule
/// line and the alternative-cause note where the finding kind carries them.
fn findings_expanded(palette: Signal<Palette>, lines: Vec<FindingLine>) -> impl IntoElement {
    view()
        .flex_col()
        .gap(px(tokens::SPACE_MD))
        .w_full()
        .test_id("fidelity-findings-expanded")
        .children(lines.into_iter().map(move |line| {
            let detail = line.detail.map(|detail| {
                text(move || detail.clone())
                    .role_label()
                    .text_color(move || palette.get().ink_3)
                    .test_id("fidelity-flag-detail")
                    .into_element()
            });
            let rule = line.rule.map(|rule| {
                text(move || rule.clone())
                    .role_label()
                    .text_color(move || palette.get().ink_3)
                    .test_id("fidelity-flag-rule")
                    .into_element()
            });
            let note = line.note.map(|note| {
                text(move || note.clone())
                    .role_label()
                    .text_color(move || palette.get().ink_3)
                    .test_id("fidelity-flag-note")
                    .into_element()
            });
            view()
                .flex_col()
                .gap(px(tokens::SPACE_XS))
                .w_full()
                .child(
                    text(move || line.sentence.clone())
                        .role_body()
                        .text_color(move || palette.get().ink)
                        .test_id("fidelity-flag-line"),
                )
                .children(detail)
                .children(rule)
                .children(note)
        }))
}

/// The disclosure chevron: pointing right while the band is closed, down
/// while it is open. `id` names the chevron so each disclosure's row keeps
/// its own, and the two never collide in the headless tree.
fn chevron(palette: Signal<Palette>, expanded: Signal<bool>, id: &'static str) -> impl IntoElement {
    view()
        .w(px(tokens::ICON_MICRO))
        .h(px(tokens::ICON_MICRO))
        .flex_shrink_0()
        .test_id(id)
        .child(dynamic(move || {
            icon(
                if expanded.get() {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                tokens::ICON_MICRO,
                move || palette.get().ink_3,
            )
        }))
}

/// The retry action of a failed analysis: resubmits a targeted analysis for
/// the current Track, the same seam as the header's Analyze action.
fn retry_action(model: Stored<UiModel>, state: UiState, track_id: TrackId) -> Box<dyn Fn()> {
    Box::new(move || submit_analysis(model, state, track_id.clone()))
}

/// The unanalyzed block, or the failed block with its reason and retry
/// action: the reason wraps the stored failure detail so the surfaces
/// cannot drift.
fn unanalyzed_or_failed_block(
    palette: Signal<Palette>,
    reason: Option<String>,
    retry: Option<Box<dyn Fn()>>,
) -> AnyElement {
    match reason {
        None => view()
            .flex_col()
            .gap(px(tokens::SPACE_XS))
            .test_id("fidelity-unanalyzed")
            .child(
                text(tr(ShellKey::InspectorNotAnalyzed))
                    .role_body()
                    .text_color(move || palette.get().ink_2),
            )
            .child(
                text(tr(FidelityKey::UnanalyzedNote))
                    .role_label()
                    .text_color(move || palette.get().ink_3),
            )
            .into_element(),
        Some(reason) => view()
            .flex_col()
            .gap(px(tokens::SPACE_XS))
            .test_id("fidelity-failed")
            .child(
                text(tr(ShellKey::InspectorCouldNotAnalyze))
                    .role_body()
                    .text_color(move || palette.get().ink_2),
            )
            .child(
                text(move || reason.clone())
                    .role_label()
                    .text_color(move || palette.get().ink_3)
                    .test_id("fidelity-failed-reason"),
            )
            .children(retry.map(|retry| {
                button::text(
                    palette,
                    "fidelity-failed-retry",
                    tr(FidelityKey::ActionRetry),
                    tr(FidelityKey::ActionRetry),
                    button::Weight::Secondary,
                    button::Density::Dense,
                    retry,
                )
                .into_element()
            }))
            .into_element(),
    }
}
