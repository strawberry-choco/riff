//! The listing header: the 28 px strip above a track listing that names the
//! columns the rows beneath it draw — the egui browser column's `HEADER_H`
//! row ([`crate::theme::tokens`]'s `HEADER_H`) rebuilt around the row's own
//! anatomy instead of one corner control.
//!
//! The strip is laid out on the row's grid: the leading cell is the order
//! control the egui `track_sort_control` was, the cells after it stand over
//! the columns they name (the album listing's `#`, then Title, Artist and
//! Album as the listing carries them, and Time in the duration's own box at
//! the tail). A field the store can order by is a press target and brightens
//! while its order stands; a field it cannot order by is a label, not a dead
//! button.
//!
//! The control keeps the egui vocabulary in its own face (`A–Z`, `Z–A`,
//! `# ↑`, `# ↓`) and opens the same four-row menu the egui
//! `track_sort_control` did, with the standing order checked. Choosing a row
//! — or pressing a field's label — writes the Library session's
//! `track_sort`; the pump's next tick sees the new value, retargets the
//! listing and mirrors it to the signal these bindings read, so no signal is
//! written here.

use nsh_core::element::desktop::{MenuItem, popup_menu_at};
use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::TrackSort;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::components::track_row::RowMode;
use crate::model::StageKind;
use crate::theme::tokens;

/// The four orders the control offers, in the egui menu's order.
pub(crate) const TRACK_SORTS: [TrackSort; 4] = [
    TrackSort::NumberAsc,
    TrackSort::NumberDesc,
    TrackSort::TitleAsc,
    TrackSort::TitleDesc,
];

/// The label the control shows for the standing order — the egui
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

/// Which of a listing's fields carries an order of its own. The store orders
/// by the file's own sequence and by title; artist, album and length are
/// drawn, never ordered, so their labels are not press targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortField {
    /// The file's own sequence: the album's track number in the Tracks
    /// column, the path order the flat listing opens in.
    Number,
    /// The display title, case-insensitive.
    Title,
}

impl SortField {
    /// The order a press on this field sets: the field's own ascending order,
    /// or the other direction when the field already holds the listing.
    fn pressed(self, sort: TrackSort) -> TrackSort {
        match (self, sort) {
            (Self::Number, TrackSort::NumberAsc) => TrackSort::NumberDesc,
            (Self::Number, _) => TrackSort::NumberAsc,
            (Self::Title, TrackSort::TitleAsc) => TrackSort::TitleDesc,
            (Self::Title, _) => TrackSort::TitleAsc,
        }
    }

    /// Whether this field holds the listing's current order. The order
    /// itself is stated once, by the leading control (`# ↑`, `A–Z`); a field
    /// that holds it only brightens, so the strip never prints the same
    /// order twice.
    fn holds(self, sort: TrackSort) -> bool {
        matches!(
            (self, sort),
            (Self::Number, TrackSort::NumberAsc | TrackSort::NumberDesc)
                | (Self::Title, TrackSort::TitleAsc | TrackSort::TitleDesc)
        )
    }

    /// The field's name in the accessible label of its press target.
    fn name(self) -> &'static str {
        match self {
            Self::Number => "track number",
            Self::Title => "title",
        }
    }
}

/// The bar above a track listing: the row's columns, named. Library listings
/// lead with the art cell (unnamed: it is the row's identity, not a fact), an
/// album's tracks with the number, a playlist's with the number and the art.
/// The order control keeps the leading cell — where a row carries its heart,
/// the one column no listing sorts — and Time holds the duration's own box at
/// the tail so the label and the digits share one right edge.
pub fn track_header(model: Stored<UiModel>, state: UiState, mode: RowMode) -> impl IntoElement {
    let mut cells: Vec<AnyElement> = Vec::with_capacity(7);
    cells.push(order_control(model, state).into_element());
    match mode {
        RowMode::Library => {
            cells.push(view().w(px(tokens::ROW_COVER)).into_element());
            cells.push(field_cell(model, state, SortField::Title, true).into_element());
            cells.push(label_cell(state, "Artist", "header-artist", true, false).into_element());
            cells.push(label_cell(state, "Album", "header-album", true, false).into_element());
        }
        RowMode::Album => {
            cells.push(field_cell(model, state, SortField::Number, false).into_element());
            cells.push(field_cell(model, state, SortField::Title, true).into_element());
        }
        RowMode::Playlist => {
            cells.push(field_cell(model, state, SortField::Number, false).into_element());
            cells.push(view().w(px(tokens::ROW_COVER)).into_element());
            cells.push(field_cell(model, state, SortField::Title, true).into_element());
            cells.push(label_cell(state, "Artist", "header-artist", true, false).into_element());
        }
    }
    // The tail mirrors the row's: the playing marker's held-open column,
    // then the duration's box with the Time label on its right edge.
    cells.push(view().w(px(tokens::ROW_MARK_W)).into_element());
    cells.push(label_cell(state, "Time", "header-time", false, true).into_element());

    view()
        .h(px(tokens::HEADER_H))
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .px(px(tokens::SPACE_SM))
        .test_id("sort-header")
        .children(cells)
}

/// The leading cell: the standing order in the egui control's own words,
/// which opens the four-row menu. It is the listing's one statement of the
/// order when no column owns it — the flat listing's file order has no
/// column to hang an arrow on.
fn order_control(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    let sort = state.track_sort;
    view()
        .w(px(tokens::FAVORITE_COL_W))
        .h_full()
        .items_center()
        .justify_center()
        .rounded(px(tokens::RADIUS_XS))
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
        )
}

/// A named column that also carries an order: the label is the press target,
/// and it brightens while its field holds the listing (the leading control
/// states which order that is).
///
/// `grow` marks a text column, which takes the row's leftover width exactly
/// as its cells do; a fixed field (the album's `#`) keeps the number cell's
/// own 24 px and right-aligns, so the label sits over the digits.
fn field_cell(
    model: Stored<UiModel>,
    state: UiState,
    field: SortField,
    grow: bool,
) -> impl IntoElement {
    let palette = state.palette;
    let sort = state.track_sort;
    let cell = view()
        .h_full()
        .justify_center()
        .rounded(px(tokens::RADIUS_XS));
    let cell = if grow {
        cell.flex_1()
    } else {
        cell.w(px(tokens::ROW_NUMBER_W))
    };
    let label = if grow {
        text(label_of(field)).truncate()
    } else {
        text(label_of(field)).truncate().text_right()
    };
    cell.test_id(match field {
        SortField::Number => "header-number",
        SortField::Title => "header-title",
    })
    .label(move || format!("Sort by {}", field.name()))
    .hover(|s| s.bg(move || palette.get().row_hover))
    .on_press(move || set_sort(model, field.pressed(sort.get())))
    .child(label.text_xs().text_color(move || {
        if field.holds(sort.get()) {
            palette.get().ink_2
        } else {
            palette.get().ink_3
        }
    }))
}

/// The word a field's column header shows.
fn label_of(field: SortField) -> &'static str {
    match field {
        SortField::Number => "#",
        SortField::Title => "Title",
    }
}

/// A column name with no order of its own: plain text, no hover, no press —
/// a control that does nothing when pressed is worse than a label. `grow`
/// marks a text column; `time` puts the label in the duration's own box at
/// the tail, right-aligned on the digits' edge.
fn label_cell(
    state: UiState,
    name: &'static str,
    test_id: &'static str,
    grow: bool,
    time: bool,
) -> impl IntoElement {
    let palette = state.palette;
    let cell = view().h_full().justify_center().test_id(test_id);
    let cell = if grow {
        cell.flex_1()
    } else if time {
        cell.w(px(tokens::ROW_DURATION_W))
    } else {
        cell
    };
    let label = if time {
        text(name).text_right()
    } else {
        text(name)
    };
    cell.child(
        label
            .text_xs()
            .truncate()
            .text_color(move || palette.get().ink_3),
    )
}

/// Open the order menu at the press's page position — the same native popup
/// the row menus use, so the platform renders and keyboard-drives it.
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

    #[test]
    fn a_field_press_takes_the_field_and_a_second_press_reverses_it() {
        // From another field's order, the press takes this one ascending;
        // from the field's own ascending order, it reverses.
        assert_eq!(
            SortField::Number.pressed(TrackSort::TitleDesc),
            TrackSort::NumberAsc
        );
        assert_eq!(
            SortField::Number.pressed(TrackSort::NumberAsc),
            TrackSort::NumberDesc
        );
        assert_eq!(
            SortField::Number.pressed(TrackSort::NumberDesc),
            TrackSort::NumberAsc
        );
        assert_eq!(
            SortField::Title.pressed(TrackSort::NumberAsc),
            TrackSort::TitleAsc
        );
        assert_eq!(
            SortField::Title.pressed(TrackSort::TitleAsc),
            TrackSort::TitleDesc
        );
        assert_eq!(
            SortField::Title.pressed(TrackSort::TitleDesc),
            TrackSort::TitleAsc
        );
    }

    #[test]
    fn only_the_field_holding_the_listing_brightens() {
        assert!(SortField::Title.holds(TrackSort::TitleAsc));
        assert!(SortField::Title.holds(TrackSort::TitleDesc));
        assert!(!SortField::Title.holds(TrackSort::NumberAsc));
        assert!(SortField::Number.holds(TrackSort::NumberAsc));
        assert!(SortField::Number.holds(TrackSort::NumberDesc));
        assert!(!SortField::Number.holds(TrackSort::TitleDesc));
    }
}
