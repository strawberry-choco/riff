//! The listing header: the 28 px strip above a track listing that carries
//! the sort control — the egui browser column's `HEADER_H` row, whose
//! top-right slot held the order control ([`crate::theme::tokens`]'
//! `HEADER_H`). The nsh port dropped the strip when the columns were
//! rebuilt, so a listing lost both the only visible statement of its order
//! and the only way to change it; this restores the egui behavior, not a
//! redesign of it.
//!
//! The control shows the standing order in the button itself (`A–Z`,
//! `Z–A`, `# ↑`, `# ↓`) and opens the same four-row menu the egui
//! `track_sort_control` did, with the standing order checked. Choosing a
//! row writes the Library session's `track_sort`; the pump's next tick
//! sees the new value, retargets the listing and mirrors it to the signal
//! the button's label reads, so no signal is written here.

use nsh_core::element::desktop::{MenuItem, popup_menu_at};
use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::TrackSort;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::model::StageKind;
use crate::theme::tokens;

/// The four orders the control offers, in the egui menu's order.
pub(crate) const TRACK_SORTS: [TrackSort; 4] = [
    TrackSort::NumberAsc,
    TrackSort::NumberDesc,
    TrackSort::TitleAsc,
    TrackSort::TitleDesc,
];

/// The label the button shows for the standing order — the egui
/// `track_sort_button_label`, character for character.
#[must_use]
pub(crate) fn button_label(sort: TrackSort) -> &'static str {
    match sort {
        TrackSort::NumberAsc => "# \u{2191}",
        TrackSort::NumberDesc => "# \u{2193}",
        TrackSort::TitleAsc => "A\u{2013}Z",
        TrackSort::TitleDesc => "Z\u{2013}A",
    }
}

/// The label one order carries inside the menu — the egui
/// `track_sort_item_label`.
#[must_use]
pub(crate) fn item_label(sort: TrackSort) -> &'static str {
    match sort {
        TrackSort::NumberAsc => "Track No. \u{2191}",
        TrackSort::NumberDesc => "Track No. \u{2193}",
        TrackSort::TitleAsc => "Title A\u{2013}Z",
        TrackSort::TitleDesc => "Title Z\u{2013}A",
    }
}

/// The order one entity column stands in, as the egui `sort_button` wrote
/// it: the direction the rows are in, and the words the click promises.
#[must_use]
pub(crate) fn entity_label(desc: bool) -> (&'static str, &'static str) {
    if desc {
        ("Z\u{2013}A", "Sort A to Z")
    } else {
        ("A\u{2013}Z", "Sort Z to A")
    }
}

/// The bar above an entity column: the same 28 px strip, its A–Z toggle at
/// the right end. Hidden while the column holds nothing — a control with
/// nothing to reorder is noise, the egui column's rule. The flag it writes
/// depends on the column's group: a section root flips the roots' direction,
/// a drill column the drills', so flipping an artist's albums never disturbs
/// the artists beside it.
pub fn entity_sort_bar(
    model: Stored<UiModel>,
    state: UiState,
    kind: StageKind,
    total: impl Fn() -> usize + Clone + 'static,
) -> impl IntoElement {
    let palette = state.palette;
    let pair = state.entity_desc;
    let root = kind.is_root_listing();
    let desc = move || {
        let (roots, drills) = pair.get();
        if root { roots } else { drills }
    };
    // The strip is rebuilt when the column's row count moves, so an empty
    // column paints no control and the first rows to land add it.
    dynamic(move || {
        if total() == 0 {
            return view().into_element();
        }
        view()
            .h(px(tokens::HEADER_H))
            .flex_row()
            .items_center()
            .justify_end()
            .px(px(tokens::SPACE_SM))
            .test_id("entity-sort-header")
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .px(px(tokens::SPACE_SM))
                    .py(px(tokens::SPACE_XS))
                    .rounded(px(tokens::RADIUS_SM))
                    .test_id("entity-sort")
                    .label(move || entity_label(desc()).1)
                    .hover(|s| s.bg(move || palette.get().row_hover))
                    .on_press(move || toggle_entity_sort(model, root))
                    .child(
                        text(move || entity_label(desc()).0)
                            .text_xs()
                            .text_color(move || palette.get().ink_3)
                            .test_id("entity-sort-label"),
                    ),
            )
            .into_element()
    })
}

/// Flip the group's direction in the session. The pump sees the new pair
/// against the one it last served, re-reads the entity columns and repaints
/// them — no store write, so nothing to bump.
fn toggle_entity_sort(model: Stored<UiModel>, root: bool) {
    model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        if root {
            library.browser_sort_desc = !library.browser_sort_desc;
        } else {
            library.drill_sort_desc = !library.drill_sort_desc;
        }
    });
}

/// The bar above a track listing: 28 px, the order control at its right
/// end on the row's own 6 px inset, so the control's edge lines up with the
/// duration column beneath it. Flat like the rows it heads — no rule, no
/// fill: the header is the same plane as the listing.
pub fn track_sort_bar(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    let sort = state.track_sort;
    view()
        .h(px(tokens::HEADER_H))
        .flex_row()
        .items_center()
        .justify_end()
        .px(px(tokens::SPACE_SM))
        .test_id("sort-header")
        .child(
            view()
                .flex_row()
                .items_center()
                .px(px(tokens::SPACE_SM))
                .py(px(tokens::SPACE_XS))
                .rounded(px(tokens::RADIUS_SM))
                .test_id("track-sort")
                .label(move || format!("Sort tracks, now {}", item_label(sort.get())))
                .hover(|s| s.bg(move || palette.get().row_hover))
                .on_press(move |event: &PressEvent| {
                    open_sort_menu(model, sort.get(), event.page_position);
                })
                .child(
                    text(move || button_label(sort.get()))
                        .text_xs()
                        .text_color(move || palette.get().ink_3)
                        .test_id("track-sort-label"),
                ),
        )
}

/// Open the order menu at the press's page position — the same native
/// popup the row menus use, so the platform renders and keyboard-drives it.
fn open_sort_menu(model: Stored<UiModel>, current: TrackSort, at: Point<Points>) {
    drop(popup_menu_at(sort_menu_items(model, current), at));
}

/// The four rows, the standing order checked. Built on demand: a menu
/// opened twice reads the session's order fresh each time.
#[must_use]
fn sort_menu_items(model: Stored<UiModel>, current: TrackSort) -> Vec<MenuItem> {
    TRACK_SORTS
        .into_iter()
        .map(|sort| {
            MenuItem::new(item_label(sort))
                .checked(sort == current)
                .on_select(move || set_sort(model, sort))
        })
        .collect()
}

/// Write the order into the Library session. The pump's next tick compares
/// it to the value it last served, retargets the listing (the window
/// re-stamps, so the scroll memory's fingerprint moves with it) and mirrors
/// it to the signal the control reads. Mutates no store, so it needs no
/// revision bump of its own.
pub(crate) fn set_sort(model: Stored<UiModel>, sort: TrackSort) {
    model.with(|m| {
        m.rt.library.lock_or_recover().track_sort = sort;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_control_shows_the_standing_order_in_the_egui_words() {
        assert_eq!(button_label(TrackSort::NumberAsc), "# \u{2191}");
        assert_eq!(button_label(TrackSort::NumberDesc), "# \u{2193}");
        assert_eq!(button_label(TrackSort::TitleAsc), "A\u{2013}Z");
        assert_eq!(button_label(TrackSort::TitleDesc), "Z\u{2013}A");
    }

    #[test]
    fn the_menu_offers_the_four_egui_orders_in_order() {
        // The same four rows the egui `track_sort_control` listed, in the
        // same order, so a muscle-memory press lands on the same row.
        assert_eq!(
            TRACK_SORTS.map(item_label),
            [
                "Track No. \u{2191}",
                "Track No. \u{2193}",
                "Title A\u{2013}Z",
                "Title Z\u{2013}A",
            ]
        );
    }

    #[test]
    fn the_entity_toggle_names_the_standing_order_and_the_click() {
        // The egui `sort_button`: the label is the direction the rows are
        // already in, the accessible name is what the click will do.
        assert_eq!(entity_label(false), ("A\u{2013}Z", "Sort Z to A"));
        assert_eq!(entity_label(true), ("Z\u{2013}A", "Sort A to Z"));
    }
}
