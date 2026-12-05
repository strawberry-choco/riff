//! The Up Next panel over the player bar: a pinned current row, the
//! upcoming window with position readouts and per-row actions (promote,
//! remove), an honest "N more" footer, and a scoped Clear — **Clear
//! upcoming** while something plays (the current keeps playing), **Clear
//! queue** when nothing does.
//!
//! The panel floats: the shell hangs it over the stage against the bar's top
//! edge, so opening it never resizes the columns behind it — the row being
//! read stays where it was. Now Playing is the one screen it does not show
//! on; that screen's own Up Next block is the same content, through the
//! shared row builder ([`up_next_row`]).
//!
//! The rows read the `PlaybackView` signal (`up_next` is the projection's
//! window) and every action rides `rt.ui_transport`, so the panel owns no
//! state of its own beyond the open flag the player bar toggles.

use nsh_core::prelude::*;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::theme::icons::{Icon, icon};
use crate::theme::motion::MotionWash;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

/// The number readout's width, the egui row's number cell.
///
/// The special "row position" for the pinned current track — it is not part
/// of the upcoming window, so it must be distinguishable from position 0.
pub(crate) const ROW_KIND_CURRENT: usize = usize::MAX;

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

/// `Up Next` and the scoped Clear; the verb follows the state (F9): with a
/// current track it reads **Clear upcoming**, dropping only what follows
/// while playback continues; with nothing playing the whole queue is
/// upcoming, so it reads **Clear queue** (the old wholesale destructor,
/// now only reachable when no song can be stopped).
fn header(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .p(px(tokens::SPACE_MD))
        .test_id("queue-header")
        .child(
            text(move || {
                let playing = state.playback.get().current.is_some();
                let total = state.playback.get().up_next_total;
                match (playing, total) {
                    (true, 0) => "Up Next".to_owned(),
                    (true, _) => format!("Up Next — {total} upcoming"),
                    (false, _) => format!("Up Next — {total} queued"),
                }
            })
            .flex_1()
            .role_label()
            .text_color(move || palette.get().ink_3),
        )
        .child(dynamic(move || {
            let playing = state.playback.get().current.is_some();
            // The label says what the verb does here; `clear_upcoming`
            // collapses to the full clear when nothing plays (everything
            // is upcoming), so one action serves both labels.
            let label = if playing {
                "Clear upcoming"
            } else {
                "Clear queue"
            };
            view()
                .on_press(move || crate::menus::track::clear_upcoming(model))
                .test_id("queue-clear")
                .label(label)
                .px(px(tokens::SPACE_SM))
                .py(px(tokens::SPACE_XS))
                .rounded(px(tokens::RADIUS_SM))
                .hover_wash()
                .hover(|s| s.bg(move || palette.get().row_hover))
                .child(
                    text(label)
                        .role_label()
                        .text_color(move || palette.get().ink_2),
                )
                .into_element()
        }))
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

/// The rows, or the empty copy. The current track is pinned above the
/// window (it is never part of `up_next`), then the upcoming rows with
/// position readouts and per-row actions, then an honest "N more" footer
/// when the queue outlives the window (F8, F10).
fn rows(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let view_snapshot = state.playback.get();
    if view_snapshot.up_next.is_empty() && view_snapshot.current.is_none() {
        return empty_copy(palette).into_element();
    }
    let mut list = view().flex_col();
    if let Some(current) = view_snapshot.current {
        list = list.child(up_next_row(
            model,
            state,
            ROW_KIND_CURRENT,
            current.metadata.display_title(&current.file_path),
            current.metadata.display_artist(),
        ));
    }
    // The upcoming window renders whenever it has rows — a parked queue with
    // nothing playing is still a queue, and "Clear queue" must be able to
    // show what it clears.
    list = list.children(
        view_snapshot
            .up_next
            .iter()
            .enumerate()
            .map(|(pos, track)| {
                let title = track.metadata.display_title(&track.file_path);
                let artist = track.metadata.display_artist();
                up_next_row(model, state, pos, title, artist)
            }),
    );
    let total = view_snapshot.up_next_total;
    let window = view_snapshot.up_next.len();
    if total > window {
        list = list.child(
            text(format!("{n} more", n = total - window))
                .test_id("queue-more")
                .role_label()
                .text_center()
                .text_color(move || palette.get().ink_3)
                .py(px(tokens::SPACE_SM)),
        );
    }
    list.into_element()
}

/// One Up Next row: `position`/current readout, title, artist, and the two
/// always-visible queue actions — promote to play next (`↳`) and remove
/// (`×`). The rows address the *upcoming window position*, so a track that
/// appears twice in the queue stays two distinct rows (F10). Both queue
/// surfaces (the floating panel and Now Playing) render through this one
/// builder so their rows cannot drift apart (F8's artist-line gap).
pub(crate) fn up_next_row(
    model: Stored<UiModel>,
    state: UiState,
    position: usize,
    title: String,
    artist: String,
) -> impl IntoElement {
    let palette = state.palette;
    let is_current = position == ROW_KIND_CURRENT;
    let readout = if is_current {
        "NOW".to_owned()
    } else {
        format!("{:2}", position + 1)
    };
    view()
        .h(px(tokens::ROW_H))
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .px(px(tokens::SPACE_MD))
        .rounded(px(tokens::RADIUS_SM))
        .test_id(if is_current {
            "queue-current"
        } else {
            "queue-row"
        })
        .label(title.clone())
        .bg(move || {
            if is_current {
                palette.get().surface_3
            } else {
                transparent_black()
            }
        })
        .hover_wash()
        .hover(|s| s.bg(move || palette.get().row_hover))
        .child(
            text(readout)
                .w(px(tokens::QUEUE_POSITION_W))
                .role_readout()
                .text_color(move || {
                    if is_current {
                        palette.get().brand_primary
                    } else {
                        palette.get().ink_3
                    }
                }),
        )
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
        .children(if is_current {
            Some(
                icon(Icon::Play, tokens::ICON_INLINE, move || {
                    palette.get().brand_primary
                })
                .into_element(),
            )
        } else {
            None
        })
        .children((!is_current).then(|| {
            view()
                .on_press(move || {
                    crate::menus::track::promote_upcoming(model, position);
                })
                .test_id("queue-promote")
                .label("Play next")
                .p(px(tokens::SPACE_XS))
                .rounded(px(tokens::RADIUS_SM))
                .hover_wash()
                .hover(|s| s.bg(move || palette.get().row_hover))
                .child(icon(Icon::SkipForward, tokens::ICON_INLINE, move || {
                    palette.get().ink_2
                }))
                .into_element()
        }))
        .children((!is_current).then(|| {
            view()
                .on_press(move || crate::menus::track::remove_upcoming(model, position))
                .test_id("queue-remove")
                .label("Remove from queue")
                .p(px(tokens::SPACE_XS))
                .rounded(px(tokens::RADIUS_SM))
                .hover_wash()
                .hover(|s| s.bg(move || palette.get().row_hover))
                .child(icon(Icon::Close, tokens::ICON_INLINE, move || {
                    palette.get().ink_2
                }))
                .into_element()
        }))
}

// ticket 08: Escape closes the Up Next panel and returns the traversal
// cursor to the queue toggle. Until the panel owns that dismissal this
// layer never matches.
pub(crate) fn dismiss_escape(_: UiState) -> bool {
    false
}
