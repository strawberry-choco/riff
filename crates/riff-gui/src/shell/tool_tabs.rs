//! The left tool rail: the 40 px tab strip at the window's left edge, its
//! tab registry, and the activation rules that switch the active tab, fold
//! or open its pane, and restore each tab's remembered stage view.
//!
//! The rail is always visible. Every left tab shows its unclipped
//! bottom-to-top rotated label, glyph below it; the active tab wears the
//! raised band whether its pane is open or folded, and inactive tabs stay
//! quiet with their titles always displayed.
//! Clicking an inactive tab activates it, opens its pane if
//! folded, and lands its remembered or default selection on the stage in one
//! action; clicking the active tab toggles only its pane. Enter and Space on
//! a focused rail tab follow the same rules. Dragging a tab past the slop
//! picks it up and marks the gap under the pointer; raising inside the rail
//! commits the order once, while a release outside or Escape restores it.
//! Alt+Up/Down on the traversal cursor moves the focused tab one slot.

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::{BrowseMode, ViewMode};
use riff_backend::domain::messages::ShellKey;

use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;
use riff_gui_model::i18n::tr;
use riff_gui_model::{LeftTab, LibraryMemory, OpenedList, SmartListSelection};
use riff_gui_theme::Palette;
use riff_gui_theme::icons::{Icon, icon};
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

use riff_gui_theme::ring::{ring_when, tab_ring};

use super::{Dir, Focus, Slot};

mod drag;

pub(crate) use drag::cancel_drag;

/// The left rail: a 40 px strip of `Tab`s in a `Tablist`, each tab 32 px
/// wide inside it. Six titled tabs no longer fit the 800×600 floor's
/// content height, so the strip scrolls itself when the height demands it,
/// compacting the tabs' vertical padding from the preferred 8 px toward
/// 4 px first.
pub(crate) fn rail(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let palette = state.palette;
    #[expect(
        clippy::cast_precision_loss,
        reason = "six tabs are exactly representable in f32"
    )]
    let tab_count = LeftTab::ALL.len() as f32;
    let label_sum: f32 = LeftTab::ALL
        .iter()
        .map(|tab| riff_gui_theme::type_roles::label_strong_width(&tr(tab.label())).ceil())
        .sum();
    let fixed = 2.0 * tokens::TOOL_RAIL_PAD_Y
        + (tab_count - 1.0) * tokens::TOOL_TAB_GAP
        + tab_count * (tokens::ICON_INLINE + tokens::TOOL_TAB_ICON_GAP)
        + label_sum;
    let tab_pad_y = signal(tokens::TOOL_TAB_PAD_Y);
    view()
        .relative()
        .w(px(tokens::TOOL_RAIL_W))
        .flex_col()
        .bg(move || palette.get().surface)
        .border_r(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().line)
        .test_id("rail-shell")
        .child(
            scroll()
                .w(px(tokens::TOOL_RAIL_W))
                .flex_1()
                .flex_col()
                .items_center()
                .py(px(tokens::TOOL_RAIL_PAD_Y))
                .gap(px(tokens::TOOL_TAB_GAP))
                .on_layout(move |frame: &Bounds<Points>| {
                    // The rail's frame is relative to the middle row, which
                    // starts under the fixed title bar; its page rectangle
                    // rejects drops outside the left rail (another rail or
                    // the stage included).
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
                    // Every titled tab has one icon, one space-width gap and
                    // its measured label; share whatever height is left over
                    // as equal top and bottom padding, bounded by the
                    // floor-safe minimum and the preferred air.
                    let pad = ((frame.size.height.0 - fixed) / (2.0 * tab_count))
                        .floor()
                        .clamp(tokens::TOOL_TAB_PAD_MIN_Y, tokens::TOOL_TAB_PAD_Y);
                    if (tab_pad_y.get_untracked() - pad).abs() > 0.01 {
                        tab_pad_y.set(pad);
                    }
                })
                .test_id("left-rail")
                .role(AccessibilityRole::Tablist)
                .label(tr(ShellKey::ToolTabsLibraryTools))
                .child(each(
                    state.left_tool_order,
                    |tab| *tab,
                    move |tab: ReadSignal<LeftTab>, at: ReadSignal<usize>| {
                        dynamic(move || {
                            rail_tab(model, state, focus, at.get(), tab.get(), tab_pad_y)
                                .into_element()
                        })
                    },
                ))
                .child(drag::insertion_mark(state, palette)),
        )
}

/// One left-rail tab. Every left tab is as tall as its content: its
/// single-line rotated label above a 16 px icon, the label's natural width
/// becoming its visual height. The label reads bottom-to-top, so the icon
/// sits below it, ahead of the title in reading order. The active tab wears
/// the raised band and `Bone` ink; inactive tabs stay transparent with
/// `Bone Dim` ink and brighten on hover.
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
    tab_pad_y: Signal<f32>,
) -> impl IntoElement {
    let palette = state.palette;
    let active = state.left_tab.get() == tab;
    let selected = move || state.left_tab.get() == tab;
    let picked = move || state.rail_drag.get().is_some_and(|drag| drag.tab == tab);
    let slot = drag::tab_slot(tab);
    let element = view()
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
        .on_responder_grant(move |event: &ResponderEvent| drag::begin_drag(state, tab, event.page))
        .on_responder_move(move |event: &ResponderEvent| drag::move_drag(state, tab, event.page))
        .on_responder_release(move |event: &ResponderEvent| {
            drag::finish_drag(model, state, focus, tab, event.page);
        })
        .on_responder_terminate(move |_event: &ResponderEvent| drag::terminate_drag(state, tab))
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
        .label(tr(tab.label()))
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
    let element = tool_tab_face(
        element,
        palette,
        RailSide::Left,
        tab.icon(),
        tr(tab.label()),
        move || active || picked(),
        move || tab_pad_y.get(),
    );
    tab_ring(
        ring_when(element, move || focus.is(Slot::Rail(at)), palette),
        palette,
    )
}

/// Which outer edge a tool rail sits on. The right rail is the left rail
/// turned half a turn: its title rotates 180° further (reads top-to-bottom
/// instead of bottom-to-top) and its glyph moves above the title instead of
/// below it, so the glyph is still the first thing read. The glyph itself
/// stays upright on both rails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RailSide {
    Left,
    Right,
}

impl RailSide {
    /// Degrees clockwise the tab title rotates on this edge.
    fn label_rotation_deg(self) -> f32 {
        match self {
            Self::Left => tokens::TOOL_TAB_LABEL_LEFT_ROTATION_DEG,
            Self::Right => tokens::TOOL_TAB_LABEL_RIGHT_ROTATION_DEG,
        }
    }

    /// Top-to-bottom column order of the face's two children. The glyph
    /// leads in reading order on both edges: below a bottom-to-top title
    /// (left), above a top-to-bottom title (right).
    fn children(self, label_slot: View, glyph: impl IntoElement) -> [AnyElement; 2] {
        match self {
            Self::Left => [label_slot.into_element(), glyph.into_element()],
            Self::Right => [glyph.into_element(), label_slot.into_element()],
        }
    }
}

/// One tool rail tab's face, shared by both rails so they read as one
/// control. The 12 px/500 single-line title sits in a square slot sized from
/// its measured natural width rounded up to a whole pixel, so the rotated
/// title fills that width as height and the tab sizes to its content plus
/// its vertical padding. The title reads bottom-to-top on the left rail and
/// top-to-bottom on the right; the glyph leads in reading order on both
/// edges — below the left title, above the right title — and the glyph
/// itself never rotates. The raised band and `Bone` ink mark the active tab
/// or a picked-up left tab; every other tab stays transparent with `Bone
/// Dim` ink until hover brightens it.
pub(crate) fn tool_tab_face(
    tab: View,
    palette: Signal<Palette>,
    side: RailSide,
    glyph: Icon,
    label: String,
    raised: impl Fn() -> bool + Copy + 'static,
    pad_y: impl Fn() -> f32 + Copy + 'static,
) -> View {
    let label_w = riff_gui_theme::type_roles::label_strong_width(&label).ceil();
    let label_slot = view()
        .w(px(label_w))
        .h(px(label_w))
        .items_center()
        .justify_center()
        .pointer_events(PointerEvents::None)
        .child(
            text(label)
                .role_label_strong()
                .text_color(move || {
                    if raised() {
                        palette.get().ink
                    } else {
                        palette.get().ink_2
                    }
                })
                .app_class("whitespace-nowrap")
                .rotate(deg(side.label_rotation_deg()))
                .group_hover(move |s| s.text_color(move || palette.get().ink)),
        );
    let glyph_view = icon(glyph, tokens::ICON_INLINE, move || {
        if raised() {
            palette.get().ink
        } else {
            palette.get().ink_2
        }
    })
    .group_hover(move |s| s.text_color(move || palette.get().ink));
    tab.h(move || px(pad_y() * 2.0 + tokens::ICON_INLINE + tokens::TOOL_TAB_ICON_GAP + label_w))
        .flex_col()
        .items_center()
        .pt(move || px(pad_y()))
        .pb(move || px(pad_y()))
        .gap(px(tokens::TOOL_TAB_ICON_GAP))
        .bg(move || {
            if raised() {
                palette.get().surface_3
            } else {
                transparent_black()
            }
        })
        .children(side.children(label_slot, glyph_view))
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
    if current == LeftTab::Settings {
        crate::screens::settings::entered(state);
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
        state
            .focus_request
            .set(Some(riff_gui_bridge::state::FocusRequest::Sidebar(0)));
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
    let right_active = state.right_tab.get_untracked();
    let properties_open = state.properties_open.get_untracked();
    model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library.ui_flags.left_tool_order = order;
        active
            .id()
            .clone_into(&mut library.ui_flags.left_tool_active);
        library.ui_flags.left_tool_open = open;
        right_active
            .id()
            .clone_into(&mut library.ui_flags.right_tool_active);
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
    let previous = state.left_tab.get_untracked();
    let switched = previous != LeftTab::SmartLists;
    if previous == LeftTab::Library {
        remember_library_view(state);
    }
    if previous == LeftTab::Settings {
        crate::screens::settings::entered(state);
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
    let previous = state.left_tab.get_untracked();
    let switched = previous != LeftTab::Playlists;
    if previous == LeftTab::Library {
        remember_library_view(state);
    }
    if previous == LeftTab::Settings {
        crate::screens::settings::entered(state);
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
    if tab == LeftTab::Settings {
        crate::screens::settings::entered(state);
    }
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
                riff_gui_model::mirror_view_fields(&library, &mut nav);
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
                riff_gui_model::mirror_view_fields(&library, &mut nav);
                nav
            });
            nav_signal.set(nav);
            crate::screens::duplicate_tracks::refresh_projection(model, state);
        }
        LeftTab::Flagged => {
            let nav_signal = state.nav;
            let mut nav = nav_signal.get_untracked();
            nav = model.with(|m| {
                let mut library = m.rt.library.lock_or_recover();
                library.view_mode = ViewMode::Library;
                m.open = None;
                nav.open = None;
                riff_gui_model::mirror_view_fields(&library, &mut nav);
                nav
            });
            nav_signal.set(nav);
        }
        LeftTab::Settings => {
            let nav_signal = state.nav;
            let mut nav = nav_signal.get_untracked();
            nav = model.with(|m| {
                let mut library = m.rt.library.lock_or_recover();
                library.view_mode = ViewMode::Settings;
                riff_gui_model::mirror_view_fields(&library, &mut nav);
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
    crate::screens::settings::entered(state);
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
    page: Option<riff_gui_model::SettingsPage>,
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
    crate::screens::settings::entered(state);
    let nav_signal = state.nav;
    let mut nav = nav_signal.get_untracked();
    nav = model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library.view_mode = ViewMode::Settings;
        riff_gui_model::mirror_view_fields(&library, &mut nav);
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
    write_open(model, state, Some(open));
}

/// Write a playlist selection onto the stage: the Library view with the
/// playlist open over it (or no list, which the Playlists stage renders as
/// its empty state), mirrored to the nav signal and the pump's open slot.
fn write_playlist_open(
    model: Stored<UiModel>,
    state: UiState,
    chosen: Option<riff_backend::domain::PlaylistId>,
) {
    write_open(model, state, chosen.map(OpenedList::Playlist));
}

/// Write the open list onto the stage: the Library view in Library browse
/// mode with no drill-down, the list open over it (or no list, which the
/// Playlists stage renders as its empty state), mirrored to the nav signal
/// and the pump's open slot.
pub(crate) fn write_open(model: Stored<UiModel>, state: UiState, open: Option<OpenedList>) {
    let nav_signal = state.nav;
    let mut nav = nav_signal.get_untracked();
    nav = model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library.view_mode = ViewMode::Library;
        library.browse_mode = BrowseMode::Library;
        library.reset_browser_path();
        m.open = open.clone();
        nav.open = open;
        riff_gui_model::mirror_view_fields(&library, &mut nav);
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
        let _ = state.duplicates.get();
        crate::screens::duplicate_tracks::refresh_order(state);
    });
    // The view-mode choreography: the bridge publishes the view-mode change
    // it already publishes (the nav signal's `view_mode`) and this effect is
    // the composition's reaction to it — the same one the tab-switch handlers
    // run. A view-mode move closes the Smart Playlist editor, and landing
    // back on Library while the Duplicates tab is active refreshes the
    // Duplicate Tracks projection. The last seen mode is tracked beside the
    // signal so the effect runs only on a real move.
    let last_view_mode = stored(None::<ViewMode>);
    effect(move || {
        let mode = state.nav.get().view_mode;
        if last_view_mode.replace(Some(mode)) == Some(mode) {
            return;
        }
        crate::screens::smart_playlists::editor::close(state);
        if mode == ViewMode::Library && state.left_tab.get_untracked() == LeftTab::Duplicates {
            crate::screens::duplicate_tracks::refresh_projection(model, state);
        }
    });
}
