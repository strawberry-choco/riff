//! The left tool rail: the 40 px tab strip at the window's left edge, its
//! tab registry, and the activation rules that switch the active tab, fold
//! or open its pane, and restore each tab's remembered stage view.
//!
//! The rail is always visible. Inactive tabs are icon-only; the active tab
//! shows its rotated label and keeps its raised band whether its pane is
//! open or folded. Clicking an inactive tab activates it, opens its pane if
//! folded, and lands its remembered or default selection on the stage in one
//! action; clicking the active tab toggles only its pane. Enter and Space on
//! a focused rail tab follow the same rules. Dragging a tab past the slop
//! picks it up and marks the gap under the pointer; raising inside the rail
//! commits the order once, while a release outside or Escape restores it.
//! Alt+Up/Down on the traversal cursor moves the focused tab one slot.

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::{BrowseMode, ViewMode};

use crate::bridge::UiModel;
use crate::bridge::state::{RailDrag, UiState};
use crate::components::track_row::text_tooltip;
use crate::model::{LeftTab, LibraryMemory, OpenedList, SmartListSelection};
use crate::theme::Palette;
use crate::theme::icons::{Icon, icon};
use crate::theme::motion::MotionWash;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

use super::{Dir, Focus, Slot, ring_when, tab_ring};

/// The left rail: a 40 px strip of `Tab`s in a `Tablist`, each tab 32 px
/// wide inside it. The rail never scrolls: the tabs fit the 600 px window
/// floor with room to spare.
pub(crate) fn rail(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let palette = state.palette;
    view()
        .relative()
        .w(px(tokens::TOOL_RAIL_W))
        .flex_col()
        .items_center()
        .py(px(tokens::SPACE_MD))
        .gap(px(tokens::SPACE_XS))
        .bg(move || palette.get().surface)
        .border_r(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().line)
        .on_layout(move |frame: &Bounds<Points>| {
            // The rail's frame is relative to the middle row, which starts
            // under the fixed title bar; its page rectangle rejects drops
            // outside the left rail (another rail or the stage included).
            let page = Bounds::new(
                point(
                    px(frame.origin.x.0),
                    px(tokens::TITLEBAR_H + frame.origin.y.0),
                ),
                frame.size,
            );
            if state.rail_page_bounds.get_untracked() != page {
                state.rail_page_bounds.set(page);
            }
        })
        .test_id("left-rail")
        .role(AccessibilityRole::Tablist)
        .label("Library tools")
        .child(each(
            state.left_tool_order,
            |tab| *tab,
            move |tab: ReadSignal<LeftTab>, at: ReadSignal<usize>| {
                dynamic(move || rail_tab(model, state, focus, at.get(), tab.get()).into_element())
            },
        ))
        .child(insertion_mark(state, palette))
}

/// One rail tab. The active tab is 110 px tall with a 16 px icon over its
/// 72 px rotated label slot; an inactive tab is 40 px tall with only its
/// icon and a flat tooltip naming it.
#[allow(
    clippy::too_many_lines,
    reason = "one tab builder holds its click, drag responder, measured box and state bands"
)]
fn rail_tab(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    at: usize,
    tab: LeftTab,
) -> impl IntoElement {
    let palette = state.palette;
    let active = state.left_tab.get() == tab;
    let selected = move || state.left_tab.get() == tab;
    let picked = move || state.rail_drag.get().is_some_and(|drag| drag.tab == tab);
    let slot = tab_slot(tab);
    let mut element = view()
        .group()
        .on_press(move || {
            if state.rail_suppress_click.get_untracked() {
                state.rail_suppress_click.set(false);
                return;
            }
            activate(model, state, tab);
        })
        .on_press_down(move || {
            state.rail_suppress_click.set(false);
        })
        .claim_touches(TouchClaim::on_move().ask(|request: &ClaimRequest| {
            let delta = request.event.gesture.delta;
            if delta.x.0.hypot(delta.y.0) > tokens::TOOL_DRAG_SLOP {
                request.claim();
            }
        }))
        .on_responder_grant(move |event: &ResponderEvent| begin_drag(state, tab, event.page))
        .on_responder_move(move |event: &ResponderEvent| move_drag(state, tab, event.page))
        .on_responder_release(move |event: &ResponderEvent| {
            finish_drag(model, state, focus, tab, event.page);
        })
        .on_responder_terminate(move |_event: &ResponderEvent| terminate_drag(state, tab))
        .on_layout(move |frame: &Bounds<Points>| {
            let mut bounds = state.rail_tab_bounds.get_untracked();
            if bounds[slot] != Some(*frame) {
                bounds[slot] = Some(*frame);
                state.rail_tab_bounds.set(bounds);
            }
        })
        .style_with(move |style| {
            style.cursor(if picked() {
                Cursor::Grabbing
            } else {
                Cursor::Grab
            })
        })
        .test_id(tab.test_id())
        .label(tab.label())
        .role(AccessibilityRole::Tab)
        .accessibility_state(move || AccessibilityState {
            selected: selected(),
            ..AccessibilityState::default()
        })
        .w(px(tokens::TOOL_TAB_W))
        .rounded(px(tokens::RADIUS_SM))
        .hover_wash()
        .hover(|s| {
            s.bg(move || {
                if state.left_tab.get() == tab || picked() {
                    palette.get().surface_3
                } else {
                    palette.get().row_hover
                }
            })
        });
    if active {
        element = element
            .h(px(tokens::TOOL_TAB_ACTIVE_H))
            .flex_col()
            .items_center()
            .pt(px(tokens::SPACE_MD))
            .pb(px(tokens::SPACE_MD))
            .gap(px(tokens::SPACE_SM))
            .bg(move || palette.get().surface_3)
            .child(icon(tab_icon(tab), tokens::ICON_INLINE, move || {
                palette.get().ink
            }))
            .child(
                view()
                    .w(px(tokens::TOOL_TAB_W))
                    .h(px(tokens::TOOL_TAB_LABEL_H))
                    .items_center()
                    .justify_center()
                    .child(
                        text(tab.label())
                            .role_label_strong()
                            .text_color(move || palette.get().ink)
                            .rotate(deg(-90.0)),
                    ),
            );
    } else {
        element = element
            .h(px(tokens::TOOL_TAB_H))
            .items_center()
            .justify_center()
            .bg(move || {
                if picked() {
                    palette.get().surface_3
                } else {
                    transparent_black()
                }
            })
            .child(
                icon(tab_icon(tab), tokens::ICON_INLINE, move || {
                    if picked() {
                        palette.get().ink
                    } else {
                        palette.get().ink_2
                    }
                })
                .group_hover(move |s| s.text_color(move || palette.get().ink)),
            )
            .tooltip(
                text_tooltip(palette, "rail-tab-tooltip", tab.label().to_owned()).into_element(),
            );
    }
    tab_ring(
        ring_when(element, move || focus.is(Slot::Rail(at)), palette),
        palette,
    )
}

/// The tab's index in [`LeftTab::ALL`], the slot its measured bounds live in.
fn tab_slot(tab: LeftTab) -> usize {
    LeftTab::ALL
        .iter()
        .position(|known| *known == tab)
        .unwrap_or(0)
}

/// The 2 px amber insertion bar, drawn over the rail at the gap the pointer
/// currently names. Nothing else moves while dragging: the tabs stay at rest
/// and the bar appears and disappears with the drag.
fn insertion_mark(state: UiState, palette: Signal<Palette>) -> impl IntoElement {
    dynamic(move || {
        let Some(drag) = state.rail_drag.get() else {
            return view().into_element();
        };
        let order = state.left_tool_order.get();
        let bounds = state.rail_tab_bounds.get();
        let top = gap_center(&order, &bounds, drag.gap)
            .map_or(0.0, |center| center - tokens::TOOL_INSERT_MARK_H / 2.0);
        view()
            .absolute()
            .left(px(tokens::TOOL_INSERT_INSET))
            .top(px(top))
            .w(px(tokens::TOOL_TAB_W))
            .h(px(tokens::TOOL_INSERT_MARK_H))
            .bg(move || palette.get().brand_ink)
            .pointer_events(PointerEvents::BoxNone)
            .test_id("rail-insertion-mark")
            .into_element()
    })
}

/// The measured vertical centre of gap `gap` in the rail's tabs: before the
/// first tab, between two measured tabs, or after the last — each centred in
/// the 4 px gap, so mixed active and inactive heights resolve from the real
/// boxes.
fn gap_center(
    order: &[LeftTab],
    bounds: &[Option<Bounds<Points>>; LeftTab::ALL.len()],
    gap: usize,
) -> Option<f32> {
    let len = order.len();
    if len == 0 {
        return None;
    }
    let half_gap = tokens::SPACE_XS / 2.0;
    if gap == 0 {
        let first = bounds[tab_slot(*order.first()?)]?;
        return Some(first.origin.y.0 - half_gap);
    }
    if gap >= len {
        let last = bounds[tab_slot(*order.last()?)]?;
        return Some(last.origin.y.0 + last.size.height.0 + half_gap);
    }
    let before = bounds[tab_slot(order[gap - 1])]?;
    let after = bounds[tab_slot(order[gap])]?;
    Some((before.origin.y.0 + before.size.height.0 + after.origin.y.0) / 2.0)
}

/// The insertion gap nearest `page.y`, compared in the rail's own points so
/// the measured tab boxes and the pointer share one origin.
fn gap_for_pointer(state: UiState, page_y: f32) -> usize {
    let order = state.left_tool_order.get_untracked();
    let bounds = state.rail_tab_bounds.get_untracked();
    let rail = state.rail_page_bounds.get_untracked();
    let local = page_y - rail.origin.y.0;
    let mut best = 0;
    let mut best_distance = f32::INFINITY;
    for gap in 0..=order.len() {
        let Some(center) = gap_center(&order, &bounds, gap) else {
            continue;
        };
        let distance = (center - local).abs();
        if distance < best_distance {
            best_distance = distance;
            best = gap;
        }
    }
    best
}

/// The tab was claimed past the slop: pick it up at the pointer's gap. The
/// order, active tab, pane fold and stage stay untouched until release.
fn begin_drag(state: UiState, tab: LeftTab, page: Point<Points>) {
    let gap = gap_for_pointer(state, page.y.0);
    state.rail_drag.set(Some(RailDrag { tab, gap }));
    // The claimed gesture never clicks, even when the platform's press
    // event arrives after the responder release.
    state.rail_suppress_click.set(true);
}

/// The responder moved: move only the insertion mark, never the order and
/// never the store.
fn move_drag(state: UiState, tab: LeftTab, page: Point<Points>) {
    let Some(drag) = state.rail_drag.get_untracked() else {
        return;
    };
    if drag.tab != tab {
        return;
    }
    let gap = gap_for_pointer(state, page.y.0);
    if gap != drag.gap {
        state.rail_drag.set(Some(RailDrag { tab, gap }));
    }
}

/// Whether `page` lies inside the left rail's measured rectangle. A release
/// outside it (on the right rail or in the stage/pane) commits nothing.
fn inside_rail(state: UiState, page: Point<Points>) -> bool {
    let rail = state.rail_page_bounds.get_untracked();
    let left = rail.origin.x.0;
    let top = rail.origin.y.0;
    page.x.0 >= left
        && page.x.0 <= left + rail.size.width.0
        && page.y.0 >= top
        && page.y.0 <= top + rail.size.height.0
}

/// The pointer released after claiming the gesture: inside the left rail
/// commit the reordered tabs in one cut (keeping the cursor attached to the
/// tab it stood on); outside, or when the order did not move, commit nothing.
fn finish_drag(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    tab: LeftTab,
    page: Point<Points>,
) {
    let Some(drag) = state.rail_drag.get_untracked() else {
        return;
    };
    if drag.tab != tab {
        return;
    }
    state.rail_drag.set(None);
    if !inside_rail(state, page) {
        return;
    }
    let order = state.left_tool_order.get_untracked();
    let Some(from) = order.iter().position(|known| *known == tab) else {
        return;
    };
    let gap = gap_for_pointer(state, page.y.0);
    let target = if gap > from { gap - 1 } else { gap };
    let target = target.min(order.len().saturating_sub(1));
    if target == from {
        return;
    }
    let mut next = order.clone();
    let moved = next.remove(from);
    next.insert(target, moved);
    if let Some(Slot::Rail(at)) = focus.slot()
        && let Some(under_cursor) = order.get(at)
        && let Some(new_at) = next.iter().position(|known| known == under_cursor)
        && new_at != at
    {
        focus.set(Slot::Rail(new_at));
    }
    state.left_tool_order.set(next);
    persist_layout(model, state);
}

/// The responder was terminated (or the pointer cancelled): restore the
/// original order by leaving it untouched and dropping the picked-up state.
fn terminate_drag(state: UiState, tab: LeftTab) {
    if state
        .rail_drag
        .get_untracked()
        .is_some_and(|drag| drag.tab == tab)
    {
        state.rail_drag.set(None);
    }
}

/// Whether a rail drag is live; Escape cancels it before any other layer.
pub(crate) fn cancel_drag(state: UiState) -> bool {
    if state.rail_drag.get_untracked().is_some() {
        state.rail_drag.set(None);
        true
    } else {
        false
    }
}

/// Alt+Up/Down with the traversal cursor on a rail tab: move that tab one
/// slot in the visual order, keep the cursor on it, and commit the same
/// order scalar. The active tab, pane fold, stage and selection stay as they
/// are; the existing playlist-entry rows keep their own reorder path.
pub(crate) fn move_by_keyboard(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    at: usize,
    dir: Dir,
) {
    if state.rail_drag.get_untracked().is_some() {
        return;
    }
    let order = state.left_tool_order.get_untracked();
    if at >= order.len() {
        return;
    }
    let target = match dir {
        Dir::Up => at.checked_sub(1),
        Dir::Down => (at + 1 < order.len()).then_some(at + 1),
        Dir::Left | Dir::Right => None,
    };
    let Some(target) = target else {
        return;
    };
    let mut next = order;
    next.swap(at, target);
    state.left_tool_order.set(next);
    focus.set(Slot::Rail(target));
    persist_layout(model, state);
}

/// The glyph each tab carries: the rail's own registry, beside the label
/// and the stable id.
fn tab_icon(tab: LeftTab) -> Icon {
    match tab {
        LeftTab::Library => Icon::Library,
        LeftTab::SmartLists => Icon::Sparkles,
        LeftTab::Playlists => Icon::List,
        LeftTab::Duplicates => Icon::Copy,
        LeftTab::Settings => Icon::Settings,
    }
}

/// A rail tab's press, or Enter/Space on the focused tab. An active tab
/// toggles only its pane — the stage, remembered selection and raised band
/// stay. An inactive tab runs the dirty-draft guard, closes any clean stage
/// override, opens its pane and switches the stage to its remembered or
/// default selection in one action.
pub(crate) fn activate(model: Stored<UiModel>, state: UiState, tab: LeftTab) {
    let current = state.left_tab.get_untracked();
    if tab == current {
        toggle_pane(model, state);
        return;
    }
    if guard_dirty_drafts(state) {
        return;
    }
    crate::screens::smart_playlists::editor::close(state);
    if current == LeftTab::Library {
        remember_library_view(state);
    }
    if tab == LeftTab::Duplicates {
        state.duplicate_return_tab.set(current);
    }
    if tab == LeftTab::Settings {
        state.settings_return_tab.set(current);
    }
    state.left_tab.set(tab);
    state.left_pane_open.set(true);
    restore_tab(model, state, tab);
    persist_layout(model, state);
}

/// Enter/Space on a traversal-focused rail tab: the same rules as the press.
pub(crate) fn activate_at(model: Stored<UiModel>, state: UiState, at: usize) {
    let order = state.left_tool_order.get_untracked();
    let Some(tab) = order.get(at).copied() else {
        return;
    };
    let before = state.left_tab.get_untracked();
    let was_open = state.left_pane_open.get_untracked();
    activate(model, state, tab);
    if tab == LeftTab::Settings
        && state.left_tab.get_untracked() == LeftTab::Settings
        && state.left_pane_open.get_untracked()
        && (before != LeftTab::Settings || !was_open)
    {
        state.focus_request.set(Some(Slot::Sidebar(0)));
    }
}

/// Ctrl+B: toggle the left pane without changing the active tab or stage.
pub(crate) fn toggle_pane(model: Stored<UiModel>, state: UiState) {
    state.left_pane_open.update(|open| *open = !*open);
    persist_layout(model, state);
}

/// Copy the frontend's layout signals onto the library session's UI flags so
/// the pump's frame-end Preferences diff commits them. The one write path for
/// active-tab, order and pane-fold changes: no handler touches the store.
pub(crate) fn persist_layout(model: Stored<UiModel>, state: UiState) {
    let order = LeftTab::encode_order(&state.left_tool_order.get_untracked());
    let active = state.left_tab.get_untracked();
    let open = state.left_pane_open.get_untracked();
    let properties_open = state.properties_open.get_untracked();
    model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library.ui_flags.left_tool_order = order;
        active
            .id()
            .clone_into(&mut library.ui_flags.left_tool_active);
        library.ui_flags.left_tool_open = open;
        library.ui_flags.properties_open = properties_open;
    });
}

/// Whether an unsaved smart-rule draft or an open tag edit blocks a tab or
/// view switch. The existing discard bands own the question; the switch
/// stands still until they answer.
pub(crate) fn guard_dirty_drafts(state: UiState) -> bool {
    if crate::screens::smart_playlists::editor::has_unsaved_draft(state) {
        state.smart_confirm_discard.set(true);
        return true;
    }
    if state.tag_edit.get_untracked().is_some() {
        // Any open tag edit — dirty or clean — stays Properties' content
        // until the discard guard resolves; a view or tab switch never
        // silently drops the session.
        if !state.tag_confirm_discard.get_untracked() {
            state.tag_pending_target.set(None);
            state.tag_confirm_discard.set(true);
        }
        return true;
    }
    false
}

/// Snapshot the Library tab's live browse view into its session memory. Only
/// a Library-stage nav state counts: a view override or another tab's open
/// list is not the Library tab's remembered selection.
pub(crate) fn remember_library_view(state: UiState) {
    let nav = state.nav.get_untracked();
    if nav.view_mode == ViewMode::Library && nav.open.is_none() {
        let memory = LibraryMemory::of(&nav);
        if state.library_memory.get_untracked() != memory {
            state.library_memory.set(memory);
        }
    }
}

/// Select a smart list (built-in or custom) in the Smart Lists tab: the tab
/// becomes active, the selection is remembered, and the stage opens that
/// list. Used by the pane rows, the editor's save/open paths and the built-in
/// empty-state actions.
pub(crate) fn select_smart_list(
    model: Stored<UiModel>,
    state: UiState,
    selection: SmartListSelection,
) {
    let switched = state.left_tab.get_untracked() != LeftTab::SmartLists;
    if state.left_tab.get_untracked() == LeftTab::Library {
        remember_library_view(state);
    }
    state.left_tab.set(LeftTab::SmartLists);
    state.smart_list_selection.set(selection.clone());
    write_smart_open(model, state, &selection);
    if switched {
        persist_layout(model, state);
    }
}

/// Select a playlist (or none, for the `No playlists yet` stage) in the
/// Playlists tab. Used by the pane rows, playlist creation and deletion.
pub(crate) fn select_playlist(
    model: Stored<UiModel>,
    state: UiState,
    chosen: Option<riff_backend::domain::PlaylistId>,
) {
    let switched = state.left_tab.get_untracked() != LeftTab::Playlists;
    if state.left_tab.get_untracked() == LeftTab::Library {
        remember_library_view(state);
    }
    state.left_tab.set(LeftTab::Playlists);
    state.playlist_selection.set(chosen.clone());
    write_playlist_open(model, state, chosen);
    if switched {
        persist_layout(model, state);
    }
}

/// The Playlists tab's resolved playlist: the remembered one while it still
/// exists, otherwise the first playlist, otherwise none.
pub(crate) fn resolved_playlist(state: UiState) -> Option<riff_backend::domain::PlaylistId> {
    let playlists = state.sidebar.get_untracked().playlists;
    if let Some(id) = state.playlist_selection.get_untracked()
        && playlists.iter().any(|row| row.id == id)
    {
        return Some(id);
    }
    playlists.first().map(|row| row.id.clone())
}

/// The Smart Lists tab's resolved selection: the remembered built-in or
/// custom list while it is still offered, otherwise the first built-in.
fn resolved_smart_list(state: UiState) -> SmartListSelection {
    let advanced = state.settings.get_untracked().flags.advanced_mode;
    match state.smart_list_selection.get_untracked() {
        SmartListSelection::Builtin(kind) => {
            if crate::shell::sidebar::smart_list_kinds(advanced).contains(&kind) {
                SmartListSelection::Builtin(kind)
            } else {
                SmartListSelection::default()
            }
        }
        SmartListSelection::Custom(id) => {
            if state
                .custom_lists
                .get_untracked()
                .iter()
                .any(|row| row.id == id)
            {
                SmartListSelection::Custom(id)
            } else {
                SmartListSelection::default()
            }
        }
    }
}

/// Restore one tab's remembered or default selection after it becomes active.
fn restore_tab(model: Stored<UiModel>, state: UiState, tab: LeftTab) {
    match tab {
        LeftTab::Library => {
            let memory = state.library_memory.get_untracked();
            let nav_signal = state.nav;
            let mut nav = nav_signal.get_untracked();
            nav = model.with(|m| {
                let mut library = m.rt.library.lock_or_recover();
                library.view_mode = ViewMode::Library;
                library.browse_mode = memory.browse_mode;
                library.library_section = memory.library_section;
                library.browser_path.clone_from(&memory.browser_path);
                m.open = None;
                nav.open = None;
                crate::model::mirror_view_fields(&library, &mut nav);
                nav
            });
            nav_signal.set(nav);
        }
        LeftTab::SmartLists => {
            let selection = resolved_smart_list(state);
            state.smart_list_selection.set(selection.clone());
            write_smart_open(model, state, &selection);
        }
        LeftTab::Playlists => {
            let chosen = resolved_playlist(state);
            state.playlist_selection.set(chosen.clone());
            write_playlist_open(model, state, chosen);
        }
        LeftTab::Duplicates => {
            let nav_signal = state.nav;
            let mut nav = nav_signal.get_untracked();
            nav = model.with(|m| {
                let mut library = m.rt.library.lock_or_recover();
                library.view_mode = ViewMode::Library;
                m.open = None;
                nav.open = None;
                crate::model::mirror_view_fields(&library, &mut nav);
                nav
            });
            nav_signal.set(nav);
            crate::screens::duplicate_tracks::refresh_projection(model, state);
        }
        LeftTab::Settings => {
            let nav_signal = state.nav;
            let mut nav = nav_signal.get_untracked();
            nav = model.with(|m| {
                let mut library = m.rt.library.lock_or_recover();
                library.view_mode = ViewMode::Settings;
                crate::model::mirror_view_fields(&library, &mut nav);
                nav
            });
            nav_signal.set(nav);
        }
    }
}

/// Escape from Duplicates returns to the remembered navigation tab without
/// changing the pane's folded state.
pub(crate) fn leave_duplicates(model: Stored<UiModel>, state: UiState) {
    if state.left_tab.get_untracked() != LeftTab::Duplicates {
        return;
    }
    let remembered = state.duplicate_return_tab.get_untracked();
    let target = if remembered == LeftTab::Duplicates {
        LeftTab::Library
    } else {
        remembered
    };
    state.left_tab.set(target);
    restore_tab(model, state, target);
    persist_layout(model, state);
}

/// Escape from Settings returns to the remembered navigation tab without
/// changing the pane's folded state.
pub(crate) fn leave_settings(model: Stored<UiModel>, state: UiState) {
    if state.left_tab.get_untracked() != LeftTab::Settings {
        return;
    }
    let remembered = state.settings_return_tab.get_untracked();
    let target = if remembered == LeftTab::Settings {
        LeftTab::Library
    } else {
        remembered
    };
    state.left_tab.set(target);
    restore_tab(model, state, target);
    persist_layout(model, state);
}

/// Open Settings on `page` (or its remembered page for `None`) from any
/// surface: the active tab becomes Settings, its pane opens, and the
/// session's view mode is synchronized with the tab. Returns whether the
/// switch was allowed through the dirty-draft guard.
pub(crate) fn open_settings(
    model: Stored<UiModel>,
    state: UiState,
    page: Option<crate::model::SettingsPage>,
) -> bool {
    let current = state.left_tab.get_untracked();
    if current != LeftTab::Settings && guard_dirty_drafts(state) {
        return false;
    }
    if current != LeftTab::Settings {
        crate::screens::smart_playlists::editor::close(state);
        if current == LeftTab::Library {
            remember_library_view(state);
        }
        state.settings_return_tab.set(current);
        state.left_tab.set(LeftTab::Settings);
    }
    if let Some(page) = page {
        state.settings_page.set(page);
    }
    state.left_pane_open.set(true);
    let nav_signal = state.nav;
    let mut nav = nav_signal.get_untracked();
    nav = model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library.view_mode = ViewMode::Settings;
        crate::model::mirror_view_fields(&library, &mut nav);
        nav
    });
    nav_signal.set(nav);
    persist_layout(model, state);
    true
}

/// The view mode the active left tab's stage needs after a stage override
/// (Now Playing) closes.
pub(crate) fn active_tab_view_mode(state: UiState) -> ViewMode {
    if state.left_tab.get_untracked() == LeftTab::Settings {
        ViewMode::Settings
    } else {
        ViewMode::Library
    }
}

/// Write a smart-list selection onto the stage: the Library view with the
/// list open over it, mirrored to the nav signal and the pump's open slot.
fn write_smart_open(model: Stored<UiModel>, state: UiState, selection: &SmartListSelection) {
    let open = match selection {
        SmartListSelection::Builtin(kind) => OpenedList::SmartList(*kind),
        SmartListSelection::Custom(id) => OpenedList::CustomList(id.clone()),
    };
    let nav_signal = state.nav;
    let mut nav = nav_signal.get_untracked();
    nav = model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library.view_mode = ViewMode::Library;
        library.browse_mode = BrowseMode::Library;
        library.reset_browser_path();
        m.open = Some(open.clone());
        nav.open = Some(open);
        crate::model::mirror_view_fields(&library, &mut nav);
        nav
    });
    nav_signal.set(nav);
}

/// Write a playlist selection onto the stage: the Library view with the
/// playlist open over it (or no list, which the Playlists stage renders as
/// its empty state), mirrored to the nav signal and the pump's open slot.
fn write_playlist_open(
    model: Stored<UiModel>,
    state: UiState,
    chosen: Option<riff_backend::domain::PlaylistId>,
) {
    let open = chosen.map(OpenedList::Playlist);
    let nav_signal = state.nav;
    let mut nav = nav_signal.get_untracked();
    nav = model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library.view_mode = ViewMode::Library;
        library.browse_mode = BrowseMode::Library;
        library.reset_browser_path();
        m.open = open.clone();
        nav.open = open;
        crate::model::mirror_view_fields(&library, &mut nav);
        nav
    });
    nav_signal.set(nav);
}

/// The tab-state effects: the Library tab's memory follows live browse
/// writes while it is active; a remembered playlist or custom smart list
/// that leaves the live rows falls back to the tab's first/default entry.
pub(crate) fn install(model: Stored<UiModel>) {
    let state = model.with(|m| m.signals());
    effect(move || {
        let _ = state.nav.get();
        if state.left_tab.get() == LeftTab::Library {
            remember_library_view(state);
        }
    });
    effect(move || {
        let playlists = state.sidebar.get().playlists.clone();
        let selected = state.playlist_selection.get_untracked();
        let present = selected
            .as_ref()
            .is_some_and(|id| playlists.iter().any(|row| &row.id == id));
        if selected.is_some() && !present {
            let next = playlists.first().map(|row| row.id.clone());
            state.playlist_selection.set(next.clone());
            if state.left_tab.get_untracked() == LeftTab::Playlists {
                write_playlist_open(model, state, next);
            }
        } else if selected.is_none()
            && state.left_tab.get_untracked() == LeftTab::Playlists
            && !playlists.is_empty()
        {
            let nav = state.nav.get_untracked();
            if nav.view_mode == ViewMode::Library
                && nav.open.is_none()
                && !state.smart_editing.get_untracked()
            {
                let first = playlists.first().map(|row| row.id.clone());
                state.playlist_selection.set(first.clone());
                write_playlist_open(model, state, first);
            }
        }
    });
    effect(move || {
        let custom = state.custom_lists.get();
        let SmartListSelection::Custom(id) = state.smart_list_selection.get_untracked() else {
            return;
        };
        if custom.iter().any(|row| row.id == id) {
            return;
        }
        let fallback = SmartListSelection::default();
        state.smart_list_selection.set(fallback.clone());
        if state.left_tab.get_untracked() == LeftTab::SmartLists
            && !state.smart_editing.get_untracked()
            && state.nav.get_untracked().view_mode == ViewMode::Library
        {
            write_smart_open(model, state, &fallback);
        }
    });
    effect(move || {
        let len = state.duplicates.get().groups.len();
        let selected = state.duplicate_selected.get_untracked();
        let clamped = if len == 0 { 0 } else { selected.min(len - 1) };
        if clamped != selected {
            state.duplicate_selected.set(clamped);
        }
    });
}
