//! The Up Next panel over the player bar: the egui `show_queue_panel`
//! behavior — a fixed-size list anchored above the bar, newest ordering by
//! the queue's own order, the current row marked, a click promoting a row to
//! play next, and a Clear control that stops and empties the queue.
//!
//! The panel floats: the shell hangs it over the stage against the bar's top
//! edge, so opening it never resizes the columns behind it — the row being
//! read stays where it was. Now Playing is the one screen it does not show
//! on; that screen's own Up Next block is the same content.
//!
//! The rows read the `PlaybackView` signal (`up_next` is the projection's
//! window) and every action rides `rt.ui_transport`, so the panel owns no
//! state of its own beyond the open flag the player bar toggles.

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::PlaybackQueue;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::theme::icons::{Icon, icon};
use crate::theme::motion::MotionWash;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

/// How many rows the panel shows — the egui panel's cap.
const QUEUE_ROWS: usize = 50;

/// The panel: header, rows (virtual-free: the cap is 50), empty copy. The
/// card alone — where it sits is the shell's business ([`crate::shell`]
/// floats it over the stage, against the player bar's top edge), so nothing
/// here takes part in the shell's layout.
pub fn panel(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .w(px(tokens::QUEUE_PANEL_W))
        .h(px(tokens::QUEUE_PANEL_H))
        .flex_col()
        .rounded(px(tokens::RADIUS_MD))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().border)
        .bg(move || palette.get().surface)
        .test_id("queue-panel")
        .child(header(model, state))
        .child(
            scroll()
                .flex_1()
                .flex_col()
                .test_id("queue-rows")
                .child(dynamic(move || rows(model, state))),
        )
}

/// `Up Next` and Clear; Clear stops playback and empties the queue.
fn header(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .p(px(tokens::SPACE_MD))
        .test_id("queue-header")
        .child(
            text("Up Next")
                .flex_1()
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
        .child(
            view()
                .on_press(move || clear(model))
                .test_id("queue-clear")
                .label("Clear queue")
                .px(px(tokens::SPACE_SM))
                .py(px(tokens::SPACE_XS))
                .rounded(px(tokens::RADIUS_SM))
                .hover_wash().hover(|s| s.bg(move || palette.get().row_hover))
                .child(
                    text("Clear")
                        .role_label()
                        .text_color(move || palette.get().ink_2),
                ),
        )
}

/// The playing identity the up-next rows compare against: the playback view's
/// current track id, without cloning the track.
#[must_use]
pub(crate) fn current_id(state: UiState) -> Option<String> {
    state.playback.get().current.map(|track| track.id.0.clone())
}

/// The empty copy both up-next surfaces show.
pub(crate) fn empty_copy(palette: Signal<crate::theme::Palette>) -> impl IntoElement {
    view()
        .flex_1()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(tokens::SPACE_XS))
        .py(px(tokens::SPACE_LG))
        .test_id("queue-empty")
        .child(
            text("Queue is empty")
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
        .child(
            text("Play a track to start your queue.")
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
}

/// The rows, or the empty copy. Rebuilt when the playback view moves.
fn rows(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let up_next = state.playback.get().up_next;
    if up_next.is_empty() {
        return empty_copy(palette).into_element();
    }
    let current = current_id(state);
    view()
        .flex_col()
        .children(up_next.iter().take(QUEUE_ROWS).map(|track| {
            let id = track.id.clone();
            let is_current = current.as_deref() == Some(id.0.as_str());
            let title = track.metadata.display_title(&track.file_path);
            let artist = track.metadata.display_artist();
            let press_id = id.clone();
            view()
                .h(px(tokens::ROW_H))
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .px(px(tokens::SPACE_MD))
                .rounded(px(tokens::RADIUS_SM))
                .test_id("queue-row")
                .label(title.clone())
                .bg(move || {
                    if is_current {
                        palette.get().surface_3
                    } else {
                        transparent_black()
                    }
                })
                .hover_wash().hover(|s| s.bg(move || palette.get().row_hover))
                .on_press(move || crate::menus::track::play_next(model, press_id.clone()))
                .child(
                    text(move || title.clone())
                        .flex_1()
                        .role_body()
                        .truncate()
                        .text_color(move || {
                            if is_current {
                                palette.get().brand_primary
                            } else {
                                palette.get().ink
                            }
                        }),
                )
                .child(
                    text(move || artist.clone())
                        .role_label()
                        .truncate()
                        .text_color(move || palette.get().ink_3),
                )
                .children(is_current.then(|| {
                    icon(Icon::Play, tokens::ICON_INLINE, move || {
                        palette.get().brand_primary
                    })
                }))
                .into_element()
        }))
        .into_element()
}

/// Stop playback and empty the queue. The engine reads the shared session,
/// so the cleared queue is what the next continuation tick sees.
fn clear(model: Stored<UiModel>) {
    model.with(|m| {
        m.rt.ui_transport.stop();
        let mut session = m.rt.playback.lock_or_recover();
        session.queue = PlaybackQueue::new(Vec::new());
        session.playback_state = riff_backend::app::state::PlaybackState::Stopped;
    });
}
