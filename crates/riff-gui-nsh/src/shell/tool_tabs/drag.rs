//! The left rail's pointer drag: picking a tab up past the slop, tracking
//! the insertion gap, and committing the reordered tabs in one cut. The
//! order, active tab and pane fold stay untouched until release.

use nsh_core::prelude::*;

use crate::bridge::UiModel;
use crate::bridge::state::{RailDrag, UiState};
use crate::model::LeftTab;
use crate::shell::{Focus, Slot};
use riff_gui_nsh_theme::Palette;
use riff_gui_nsh_theme::tokens;

use super::persist_layout;

/// The tab's index in [`LeftTab::ALL`], the slot its measured bounds live in.
pub(super) fn tab_slot(tab: LeftTab) -> usize {
    LeftTab::ALL
        .iter()
        .position(|known| *known == tab)
        .unwrap_or(0)
}

/// The 2 px amber insertion bar, drawn over the rail at the gap the pointer
/// currently names. Nothing else moves while dragging: the tabs stay at rest
/// and the bar appears and disappears with the drag.
pub(super) fn insertion_mark(state: UiState, palette: Signal<Palette>) -> impl IntoElement {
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
pub(super) fn begin_drag(state: UiState, tab: LeftTab, page: Point<Points>) {
    let gap = gap_for_pointer(state, page.y.0);
    state.rail_drag.set(Some(RailDrag { tab, gap }));
    // The claimed gesture never clicks, even when the platform's press
    // event arrives after the responder release.
    state.rail_suppress_click.set(true);
}

/// The responder moved: move only the insertion mark, never the order and
/// never the store.
pub(super) fn move_drag(state: UiState, tab: LeftTab, page: Point<Points>) {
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
pub(super) fn finish_drag(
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
pub(super) fn terminate_drag(state: UiState, tab: LeftTab) {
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
