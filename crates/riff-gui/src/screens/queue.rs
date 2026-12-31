//! The Up Next panel over the player bar: a pinned current row, the
//! upcoming window with position readouts, a single press that selects and a
//! double press that plays now, an explicit row menu (Play now, Play next,
//! Remove from queue), an honest "N more" footer, and a scoped Clear that
//! asks for confirmation: **Clear upcoming** while something plays (the
//! current keeps playing) or **Clear queue** when nothing does.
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
use riff_backend::app::state::ViewMode;
use riff_backend::domain::messages::{LibraryKey, MenusKey, ShellKey};
use std::rc::Rc;

use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;
use riff_gui_components::button::{self, Density, Weight};
use riff_gui_components::track_row::text_tooltip;
use riff_gui_model::i18n::{tr, tr_plural};
use riff_gui_model::render_text_or_key;
use riff_gui_shell::{Focus, Slot};
use riff_gui_theme::icons::{Icon, icon};
use riff_gui_theme::motion::{MotionArrival, MotionWash, RevealOnHover, queue_entrance};
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

/// The number readout's width, the egui row's number cell.
///
/// The special "row position" for the pinned current track — it is not part
/// of the upcoming window, so it must be distinguishable from position 0.
pub(crate) const ROW_KIND_CURRENT: usize = usize::MAX;

/// One element ref per addressable queue segment row. Segment row 0 is the
/// pinned current track while it is drawn; with no current track it is the
/// first upcoming row. Both queue surfaces draw the same rows, so both own
/// one set: a step onto a row asks the element's enclosing scroll to show it
/// ([`reveal`]).
pub(crate) type QueueRefs = Rc<Vec<ElementRef>>;

/// A fresh set of row refs, one per addressable queue row. The window is the
/// pump's own cap, so a row the projection can publish always has a ref.
pub(crate) fn refs() -> QueueRefs {
    Rc::new(
        (0..=riff_gui_bridge::pump::UP_NEXT_LIMIT)
            .map(|_| element_ref())
            .collect(),
    )
}

/// Scroll the cursor's queue row into view. The effect watches the traversal
/// and reveals only the row it stands on; the refs belong to the surface
/// that drew the rows, so the panel and Now Playing's inline block each
/// reveal their own copy.
pub(crate) fn reveal(focus: Focus, rows: QueueRefs) {
    effect(move || {
        if let Some(Slot::Queue(row)) = focus.slot()
            && let Some(row_ref) = rows.get(row)
        {
            row_ref.reveal(
                RevealOptions::default()
                    .vertical(ScrollAlignment::Nearest)
                    .animated(false),
            );
        }
    });
}

/// The panel: header, rows (virtual-free: the cap is 50), empty copy. The
/// card alone — where it sits is the shell's business ([`riff_gui_shell`]
/// floats it over the stage, against the player bar's top edge), so nothing
/// here takes part in the shell's layout.
pub fn panel(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    row_refs: QueueRefs,
    width: f32,
) -> impl IntoElement {
    let palette = state.palette;
    view()
        .w(px(width))
        .h(px(tokens::QUEUE_PANEL_H))
        .flex_col()
        .rounded(px(tokens::RADIUS_MD))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().border)
        .bg(move || palette.get().surface)
        .test_id("queue-panel")
        .arriving(queue_entrance())
        .child(header(model, state))
        .child(
            scroll()
                .flex_1()
                .flex_col()
                .test_id("queue-rows")
                .child(dynamic(move || rows(model, state, focus, &row_refs))),
        )
}

/// The heading words both Up Next surfaces show, from the `(has current,
/// total)` pair. A queue with nothing in it reads `Up Next`; otherwise the
/// count says what it qualifies — `upcoming` while something plays, `queued`
/// when the whole queue sits ahead of playback.
pub(crate) fn heading(has_current: bool, total: usize) -> String {
    match (has_current, total) {
        (_, 0) => tr(LibraryKey::UpNext),
        (true, _) => tr_plural(LibraryKey::UpNextUpcoming, total as u64, &[]),
        (false, _) => tr_plural(LibraryKey::UpNextQueued, total as u64, &[]),
    }
}

/// `Up Next` and the scoped Clear; the verb follows the state (F9): with a
/// current track it reads **Clear upcoming**, dropping only what follows
/// while playback continues; with nothing playing the whole queue is
/// upcoming, so it reads **Clear queue** (the old wholesale destructor,
/// now only reachable when no song can be stopped). The Clear control only
/// arms the confirmation band below it (F8); nothing is removed until the
/// band's own Clear is pressed. An empty queue renders no Clear at all:
/// there is nothing to act on, and the empty copy already carries the
/// message (F14).
fn header(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_col()
        .test_id("queue-header")
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .p(px(tokens::SPACE_MD))
                .child(
                    text(move || {
                        let playback = state.playback.get();
                        heading(playback.current.is_some(), playback.up_next_total)
                    })
                    .flex_1()
                    .role_label()
                    .text_color(move || palette.get().ink_3),
                )
                .child(dynamic(move || {
                    let playback = state.playback.get();
                    // With nothing upcoming there is nothing to clear, whether
                    // or not a current track is playing (F24); the header
                    // keeps only its title rather than a dead verb.
                    if playback.up_next_total == 0 {
                        return view().into_element();
                    }
                    let playing = playback.current.is_some();
                    // The label says what the verb does here; `clear_upcoming`
                    // collapses to the full clear when nothing plays
                    // (everything is upcoming), so one action serves both
                    // labels.
                    let label = if playing {
                        tr(LibraryKey::ClearUpcoming)
                    } else {
                        tr(LibraryKey::ClearQueue)
                    };
                    let clear = view()
                        .on_press(move || state.queue_clear_confirm.set(true))
                        .test_id("queue-clear")
                        .label(label.clone())
                        .px(px(tokens::SPACE_SM))
                        .py(px(tokens::SPACE_XS))
                        .rounded(px(tokens::RADIUS_SM))
                        .hover_wash()
                        .hover(|s| s.bg(move || palette.get().row_hover))
                        .child(
                            text(label)
                                .role_label()
                                .text_color(move || palette.get().ink_2),
                        );
                    // Clear is a native Tab stop: the ring follows the core's
                    // focus state, the same token the cursor ring uses.
                    riff_gui_theme::ring::tab_ring(clear, palette).into_element()
                })),
        )
        .child(dynamic(move || clear_confirm_band(model, state)))
}

/// The armed Clear band: the scoped count it would drop, a Confirm and a
/// Cancel. Only Confirm clears; Cancel and Escape disarm and leave the
/// queue alone.
fn clear_confirm_band(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    if !state.queue_clear_confirm.get() {
        return view().into_element();
    }
    let playback = state.playback.get();
    // Nothing upcoming remains to confirm (F24): a current track with zero
    // upcoming would otherwise ask "Clear 0 upcoming?", so render nothing
    // rather than a band that would clear nothing.
    if playback.up_next_total == 0 {
        return view().into_element();
    }
    let question = match playback.current {
        Some(_) => tr_plural(
            LibraryKey::ClearUpcomingConfirm,
            playback.up_next_total as u64,
            &[],
        ),
        None => tr(LibraryKey::ClearQueueConfirm),
    };
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .px(px(tokens::SPACE_MD))
        .pb(px(tokens::SPACE_MD))
        .test_id("queue-clear-band")
        .child(
            text(question)
                .flex_1()
                .role_label()
                .text_color(move || palette.get().ink_2),
        )
        .child(button::text(
            palette,
            "queue-clear-confirm",
            tr(LibraryKey::Clear),
            tr(LibraryKey::Clear),
            Weight::Secondary,
            Density::Dense,
            move || {
                riff_gui_bridge::menus::track::clear_upcoming(model);
                state.queue_clear_confirm.set(false);
            },
        ))
        .child(button::text(
            palette,
            "queue-clear-cancel",
            tr(ShellKey::SidebarCancel),
            tr(ShellKey::SidebarCancel),
            Weight::Secondary,
            Density::Dense,
            move || state.queue_clear_confirm.set(false),
        ))
        .into_element()
}

/// The empty copy both up-next surfaces show.
pub(crate) fn empty_copy(palette: Signal<riff_gui_theme::Palette>) -> impl IntoElement {
    view()
        .flex_1()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(tokens::SPACE_XS))
        .py(px(tokens::SPACE_LG))
        .test_id("queue-empty")
        .child(
            text(tr(LibraryKey::QueueEmptyTitle))
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
        .child(
            text(tr(LibraryKey::QueueEmptyHint))
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
}

/// The panel's rows: its own empty policy ("Queue is empty"), then the
/// shared list body.
fn rows(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    row_refs: &[ElementRef],
) -> AnyElement {
    let view_snapshot = state.playback.get();
    if view_snapshot.up_next.is_empty() && view_snapshot.current.is_none() {
        return empty_copy(state.palette).into_element();
    }
    view()
        .flex_col()
        .children(up_next_list(model, state, focus, row_refs, "queue-more"))
        .into_element()
}

/// The Up Next list body both surfaces draw: the pinned current track when
/// present (it is never part of `up_next`), then the upcoming window with
/// its position readouts and per-row actions, then an honest "N more" footer
/// when the queue outlives the window (F8, F10). The pinned row takes
/// segment row 0, so each upcoming row and its ref are addressed as
/// `position + pinned`; a parked queue starts that addressing at 0.
///
/// The caller has already applied its own empty policy — the panel shows
/// "Queue is empty", Now Playing renders no block — and passes the footer
/// test id its surface's automation looks for.
pub(crate) fn up_next_list(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    row_refs: &[ElementRef],
    footer_test_id: &str,
) -> Vec<AnyElement> {
    let palette = state.palette;
    let view_snapshot = state.playback.get();
    let pinned = view_snapshot.current.is_some();
    let mut list = Vec::with_capacity(view_snapshot.up_next.len() + 2);
    if let Some(current) = view_snapshot.current {
        list.push(
            up_next_row(
                model,
                state,
                focus,
                row_refs[0],
                ROW_KIND_CURRENT,
                render_text_or_key(current.metadata.display_title_or_key(&current.file_path)),
                render_text_or_key(current.metadata.display_artist_or_key()),
            )
            .into_element(),
        );
    }
    // The upcoming window renders whenever it has rows — a parked queue with
    // nothing playing is still a queue, and "Clear queue" must be able to
    // show what it clears. The pinned row, when drawn, takes segment row 0;
    // otherwise position 0 is the segment's first row.
    list.extend(
        view_snapshot
            .up_next
            .iter()
            .enumerate()
            .map(|(pos, track)| {
                let title =
                    render_text_or_key(track.metadata.display_title_or_key(&track.file_path));
                let artist = render_text_or_key(track.metadata.display_artist_or_key());
                let row = pos + usize::from(pinned);
                up_next_row(model, state, focus, row_refs[row], pos, title, artist).into_element()
            }),
    );
    let total = view_snapshot.up_next_total;
    let window = view_snapshot.up_next.len();
    if total > window {
        list.push(
            text(tr_plural(
                LibraryKey::MoreCount,
                (total - window) as u64,
                &[],
            ))
            .test_id(footer_test_id)
            .role_label()
            .text_center()
            .text_color(move || palette.get().ink_3)
            .py(px(tokens::SPACE_SM))
            .into_element(),
        );
    }
    list
}

/// One Up Next row: `position`/current readout, title, artist, a single
/// press that selects and a double press that plays now, the row menu, and
/// the small remove icon (`×`). The rows address the *upcoming window
/// position*, so a track that appears twice in the queue stays two distinct
/// rows (F10). Both queue surfaces (the floating panel and Now Playing)
/// render through this one builder so their rows cannot drift apart (F8's
/// artist-line gap).
///
/// The row is a cursor stop (segment row 0 is the pinned current when it is
/// drawn; otherwise row `n` is upcoming position `n`) and a native Tab stop:
/// it paints both rings, and its ref is the one the surface's reveal scrolls
/// to.
#[allow(clippy::too_many_arguments)]
pub(crate) fn up_next_row(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    row_ref: ElementRef,
    position: usize,
    title: String,
    artist: String,
) -> impl IntoElement {
    let palette = state.palette;
    let is_current = position == ROW_KIND_CURRENT;
    let pinned = usize::from(state.playback.get().current.is_some());
    let queue_row = if is_current { 0 } else { position + pinned };
    let readout = if is_current {
        tr(LibraryKey::Now)
    } else {
        format!("{:2}", position + 1)
    };
    // The title truncates in a width the panel's card fixes; the gloss
    // carries the same value the cell draws, so the row read is never cut
    // short by the panel's width.
    let title_tip = title.clone();
    let row = view()
        .element_ref(&row_ref)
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
        .group()
        .bg(move || {
            if is_current {
                palette.get().surface_3
            } else {
                transparent_black()
            }
        })
        .hover_wash();
    // The pinned current row keeps its raised band while hovered; only
    // upcoming rows wash on hover (F7).
    let row = if is_current {
        row
    } else {
        row.hover(|s| s.bg(move || palette.get().row_hover))
    };
    // A single press selects the row by moving the traversal cursor; the
    // second press of a pair plays it now. The pinned current row has
    // nothing to play and stays inert.
    let row = if is_current {
        row
    } else {
        row_actions(row, model, state, focus, queue_row, position)
    };
    let row = row
        .key(format!("queue-row-{position}"))
        .child(
            text(readout)
                .w(px(tokens::QUEUE_POSITION_W))
                .role_readout()
                .text_color(move || {
                    if is_current {
                        palette.get().brand_ink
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
                        palette.get().brand_ink
                    } else {
                        palette.get().ink
                    }
                })
                .tooltip(
                    dynamic(move || {
                        text_tooltip(palette, "queue-title-tooltip", title_tip.clone())
                            .into_element()
                    })
                    .into_element(),
                ),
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
                    palette.get().brand_ink
                })
                .into_element(),
            )
        } else {
            None
        })
        .children((!is_current).then(|| remove_action(model, position, palette)))
        // The row takes presses, so it is a pressable Tab stop with the same
        // ring as every other listing row.
        .focusable(true);
    // The cursor ring's reactive base goes last so the Tab helper's
    // transparent rest colour cannot paint over it; the `focus_visible`
    // state style still wins while native focus holds the row.
    riff_gui_theme::ring::ring_when(
        riff_gui_theme::ring::tab_ring(row, palette),
        move || focus.is(Slot::Queue(queue_row)),
        palette,
    )
}

/// The upcoming row's gestures: one press selects, a double press plays it
/// now, and the context menu carries the same verbs plus Remove. The
/// accessibility description states the gestures the label cannot.
fn row_actions<E: nsh_core::element::Accessible + nsh_core::element::Interactive>(
    row: E,
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    queue_row: usize,
    position: usize,
) -> E {
    row.accessibility_description(tr(LibraryKey::QueueRowAria))
        .on_press(move |event: &PressEvent| {
            focus.set(Slot::Queue(queue_row));
            if event.clicks == 2
                && let Some(id) = state
                    .playback
                    .get_untracked()
                    .up_next
                    .get(position)
                    .map(|track| track.id.clone())
            {
                riff_gui_bridge::menus::track::play(model, id);
            }
        })
        .on_context_menu(move |event: &ContextMenuEvent| {
            focus.set(Slot::Queue(queue_row));
            riff_gui_bridge::menus::track::open_queue_menu(model, position, event.page_position);
        })
}

/// The row's one icon action: remove from the queue (`×`), addressed by the
/// same upcoming window position the row does. It rests invisible and
/// appears while the row is hovered or holds keyboard focus, so the queue
/// reads as text until the pointer or cursor reaches a row (F10). The
/// pinned current row draws no icon ([`up_next_row`] skips this).
fn remove_action(
    model: Stored<UiModel>,
    position: usize,
    palette: Signal<riff_gui_theme::Palette>,
) -> impl IntoElement {
    let remove = view()
        .on_press(move || riff_gui_bridge::menus::track::remove_upcoming(model, position))
        .test_id("queue-remove")
        .label(tr(MenusKey::ItemRemoveFromQueue))
        .p(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_SM))
        .reveal_on_hover()
        .hover(|s| s.bg(move || palette.get().row_hover))
        .child(icon(Icon::Close, tokens::ICON_INLINE, move || {
            palette.get().ink_2
        }));
    // The remove target is a native Tab stop with the shared reserved-border
    // ring, revealed by the row's hover or keyboard focus (F3).
    riff_gui_theme::ring::tab_ring(remove, palette)
}

/// Escape closes the floating panel and reports so; the dispatcher then
/// lands the cursor on the queue toggle. The armed Clear band belongs to
/// the dispatcher's confirmation layer, which disarms it before this
/// function runs. Now Playing's inline Up Next is that screen's own
/// surface, so this layer declines there and the stage overlay's close
/// layer runs.
pub(crate) fn dismiss_escape(model: Stored<UiModel>, state: UiState) -> bool {
    if state.nav.get_untracked().view_mode == ViewMode::NowPlaying {
        return false;
    }
    if !state.queue_open.get_untracked() {
        return false;
    }
    riff_gui_bridge::runtime::toggle_queue_open(model, state);
    true
}
