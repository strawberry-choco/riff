//! Fidelity: the second tab in the right tool rail and the 300 px report
//! pane it shares with Properties. This slice installs the pane shell: the
//! fixed Properties header height, the muted `FIDELITY` label at the left,
//! the 24 px close control at the right, and the scrolling body with the
//! standard `Select track` placeholder when no Track is selected, an entity
//! selection is showing, or the active view is unsupported (Settings, Now
//! Playing and the Smart Playlist editor).
//!
//! The report content itself (measured rows, spectrogram, loudness
//! distribution) lands in ticket 07 through [`report_body`] and
//! [`shows_report`], leaving the shell and its placeholder states here.

use nsh_core::prelude::*;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::theme::Palette;
use crate::theme::icons::{Icon, icon};
use crate::theme::motion::MotionWash;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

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
                .child(dynamic(move || {
                    if supports_report(state) && state.selection.get().is_some() {
                        report_body().into_element()
                    } else {
                        placeholder(palette).into_element()
                    }
                })),
        )
}

/// Whether the active view supports the Fidelity report: the same stage set
/// as the Properties readout (Library listings including Folders, Playlists,
/// Smart Lists and the Duplicate Tracks stage). Settings, Now Playing and
/// the Smart Playlist editor are unsupported and show the placeholder.
pub(crate) fn supports_report(state: UiState) -> bool {
    crate::screens::inspector::supports_right_pane(state)
}

/// Whether the Fidelity pane shows a report right now, so Escape may fold
/// it. Ticket 07 lands the report content and replaces this seam with the
/// report-available predicate; until then every Fidelity pane is
/// placeholder-only and Escape leaves it open.
pub(crate) fn shows_report(_model: Stored<UiModel>, _state: UiState) -> bool {
    false
}

/// The fixed-height header: the muted `FIDELITY` label at the left and the
/// pane's close control at the right. The height matches the Properties
/// header so switching tabs never shifts the body.
fn header(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .px(px(tokens::SPACE_LG))
        .h(px(tokens::PROPERTIES_HEADER_H))
        .test_id("fidelity-header")
        .child(
            text("FIDELITY")
                .flex_1()
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("fidelity-kind"),
        )
        .child(close_control(model, state))
}

/// The header's close: 24 px square around the 14 px glyph. Folding here
/// shares the persisted right-pane state with the rail tabs.
fn close_control(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    crate::shell::tab_ring(
        view()
            .on_press(move || crate::screens::inspector::close(model, state))
            .test_id("fidelity-close")
            .label("Close Fidelity")
            .w(px(tokens::INSPECTOR_CLOSE))
            .h(px(tokens::INSPECTOR_CLOSE))
            .items_center()
            .justify_center()
            .rounded(px(tokens::RADIUS_SM))
            .hover_wash()
            .hover(|s| s.bg(move || palette.get().row_hover))
            .child(icon(Icon::Close, tokens::ICON_INLINE, move || {
                palette.get().ink_3
            })),
        palette,
    )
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

/// The scrolling report body. Ticket 07 replaces this empty scroll with the
/// report content (track identity, measured rows, spectrogram, loudness
/// distribution and footer); the placeholder path stays above it.
fn report_body() -> impl IntoElement {
    scroll().flex_1().flex_col().test_id("fidelity-report")
}
