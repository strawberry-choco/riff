//! The listing header: the 28 px strip above a track listing that names the
//! columns the rows beneath it draw — the egui browser column's `HEADER_H`
//! row ([`riff_gui_nsh_theme::tokens`]'s `HEADER_H`) rebuilt around the row's own
//! anatomy instead of one corner control.
//!
//! The strip is laid out on the row's grid: the leading cell is the sort
//! menu, the cells after it stand over the columns they name (the album
//! listing's `#`, then Title, Artist and Album as the listing carries them,
//! and Time in the duration's own box at the tail). Every named column is a
//! press target: a press takes the field's own order, a second reverses it,
//! and the field's label carries the arrow while it holds the listing.
//!
//! One order has no column to carry it — the flat listing's file order,
//! which is what a row is before any column sorts it. The leading cell
//! states that one (`# ↑`, `# ↓`, the egui control's own words) and is the
//! menu everywhere else, so the strip always says which order stands,
//! exactly once.

use nsh_core::element::desktop::{MenuItem, popup_menu_at};
use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::TrackSort;
use riff_backend::domain::messages::ComponentsKey;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::i18n::{tr, tr_args};
use crate::model::StageKind;
use riff_gui_nsh_components::track_row::RowMode;
use riff_gui_nsh_theme::icons::{Icon, icon};
use riff_gui_nsh_theme::motion::MotionWash;
use riff_gui_nsh_theme::tokens;
use riff_gui_nsh_theme::type_roles::TypeRole;

/// Every order the menu offers, field by field and direction by direction.
pub(crate) const TRACK_SORTS: [TrackSort; 10] = [
    TrackSort::NumberAsc,
    TrackSort::NumberDesc,
    TrackSort::TitleAsc,
    TrackSort::TitleDesc,
    TrackSort::ArtistAsc,
    TrackSort::ArtistDesc,
    TrackSort::AlbumAsc,
    TrackSort::AlbumDesc,
    TrackSort::DurationAsc,
    TrackSort::DurationDesc,
];

/// The label one order carries inside the menu — the egui
/// `track_sort_item_label`'s shape, one per field.
#[must_use]
pub(crate) fn item_label(sort: TrackSort) -> ComponentsKey {
    match sort {
        TrackSort::NumberAsc => ComponentsKey::SortTrackNumberAsc,
        TrackSort::NumberDesc => ComponentsKey::SortTrackNumberDesc,
        TrackSort::TitleAsc => ComponentsKey::SortTitleAsc,
        TrackSort::TitleDesc => ComponentsKey::SortTitleDesc,
        TrackSort::ArtistAsc => ComponentsKey::SortArtistAsc,
        TrackSort::ArtistDesc => ComponentsKey::SortArtistDesc,
        TrackSort::AlbumAsc => ComponentsKey::SortAlbumAsc,
        TrackSort::AlbumDesc => ComponentsKey::SortAlbumDesc,
        TrackSort::DurationAsc => ComponentsKey::SortDurationAsc,
        TrackSort::DurationDesc => ComponentsKey::SortDurationDesc,
    }
}

/// The file order's short label — the egui `track_sort_button_label`, shown
/// in the leading cell when no column of the listing can carry that order.
#[must_use]
fn file_order_label(sort: TrackSort) -> ComponentsKey {
    match sort {
        TrackSort::NumberDesc => ComponentsKey::SortFileOrderDesc,
        _ => ComponentsKey::SortFileOrderAsc,
    }
}

/// The order one entity column stands in, as the egui `sort_button` wrote
/// it: the direction the rows are in, and the words the click promises.
#[must_use]
pub(crate) fn entity_label(desc: bool) -> (ComponentsKey, ComponentsKey) {
    if desc {
        (ComponentsKey::SortDirectionZa, ComponentsKey::SortTooltipAz)
    } else {
        (ComponentsKey::SortDirectionAz, ComponentsKey::SortTooltipZa)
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
            .child(riff_gui_nsh_theme::ring::tab_ring(
                view()
                    .flex_row()
                    .items_center()
                    .px(px(tokens::SPACE_SM))
                    .py(px(tokens::SPACE_XS))
                    .rounded(px(tokens::RADIUS_SM))
                    .test_id("entity-sort")
                    .label(move || tr(entity_label(desc()).1))
                    .hover_wash()
                    .hover(|s| s.bg(move || palette.get().row_hover))
                    .on_press(move || toggle_entity_sort(model, root))
                    .child(
                        text(move || tr(entity_label(desc()).0))
                            .role_label()
                            .text_color(move || palette.get().ink_3)
                            .test_id("entity-sort-label"),
                    ),
                palette,
            ))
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

/// A field a listing's header can order by: the file's own sequence, or one
/// of the four columns the rows draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortField {
    /// The file's own sequence: the album's track number in the Tracks
    /// column, the path order the flat listing opens in.
    Number,
    /// The display title, case-insensitive.
    Title,
    /// The display artist, case-insensitive.
    Artist,
    /// The display album, case-insensitive.
    Album,
    /// The length, shortest first; unknown lengths sort as zero.
    Duration,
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
            (Self::Artist, TrackSort::ArtistAsc) => TrackSort::ArtistDesc,
            (Self::Artist, _) => TrackSort::ArtistAsc,
            (Self::Album, TrackSort::AlbumAsc) => TrackSort::AlbumDesc,
            (Self::Album, _) => TrackSort::AlbumAsc,
            (Self::Duration, TrackSort::DurationAsc) => TrackSort::DurationDesc,
            (Self::Duration, _) => TrackSort::DurationAsc,
        }
    }

    /// Whether this field holds the listing's current order, and so carries
    /// the arrow.
    fn holds(self, sort: TrackSort) -> bool {
        matches!(
            (self, sort),
            (Self::Number, TrackSort::NumberAsc | TrackSort::NumberDesc)
                | (Self::Title, TrackSort::TitleAsc | TrackSort::TitleDesc)
                | (Self::Artist, TrackSort::ArtistAsc | TrackSort::ArtistDesc)
                | (Self::Album, TrackSort::AlbumAsc | TrackSort::AlbumDesc)
                | (
                    Self::Duration,
                    TrackSort::DurationAsc | TrackSort::DurationDesc
                )
        )
    }

    /// The word the column's header shows.
    fn label(self) -> ComponentsKey {
        match self {
            Self::Number => ComponentsKey::SortColumnNumber,
            Self::Title => ComponentsKey::SortColumnTitle,
            Self::Artist => ComponentsKey::SortColumnArtist,
            Self::Album => ComponentsKey::SortColumnAlbum,
            Self::Duration => ComponentsKey::SortColumnTime,
        }
    }

    /// The field's name in the accessible label of its press target.
    fn name(self) -> ComponentsKey {
        match self {
            Self::Number => ComponentsKey::SortFieldTrackNumber,
            Self::Title => ComponentsKey::SortFieldTitle,
            Self::Artist => ComponentsKey::SortFieldArtist,
            Self::Album => ComponentsKey::SortFieldAlbum,
            Self::Duration => ComponentsKey::SortFieldTime,
        }
    }

    /// How much room the field's header cell takes: a text column grows into
    /// the row's leftover width exactly as its cells do, the number keeps the
    /// row's 24 px sequence cell, and Time the duration's 44 px box.
    fn span(self) -> FieldSpan {
        match self {
            Self::Number => FieldSpan::Number,
            Self::Duration => FieldSpan::Duration,
            Self::Title => FieldSpan::Grow(0),
            Self::Artist => FieldSpan::Grow(1),
            Self::Album => FieldSpan::Grow(2),
        }
    }
}

/// The width a header cell takes, mirroring the row cell it heads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldSpan {
    /// A text column: the row's leftover width, shared by the growth factor
    /// at this index in [`tokens::COLUMN_GROW`] — the same factors the row's
    /// cells grow by, so each label stays over its column.
    Grow(usize),
    /// The sequence cell's 24 px, right-aligned.
    Number,
    /// The duration's 44 px, right-aligned on the digits' edge.
    Duration,
}

/// The bar above a track listing: the row's columns, named. Library listings
/// lead with the art cell (unnamed: it is the row's identity, not a fact), an
/// album's tracks with the number, a playlist's with the number and the art.
/// The sort control keeps the leading cell — where a row carries its heart,
/// the one column no listing sorts — and Time holds the duration's own box at
/// the tail so the label and the digits share a right edge.
pub fn track_header(model: Stored<UiModel>, state: UiState, mode: RowMode) -> impl IntoElement {
    let number_column = matches!(mode, RowMode::Album | RowMode::Playlist);
    let mut cells: Vec<AnyElement> = Vec::with_capacity(7);
    cells.push(order_control(model, state, number_column).into_element());
    match mode {
        RowMode::Library => {
            cells.push(view().w(px(tokens::ROW_COVER)).into_element());
            cells.push(field_cell(model, state, SortField::Title).into_element());
            cells.push(field_cell(model, state, SortField::Artist).into_element());
            cells.push(field_cell(model, state, SortField::Album).into_element());
        }
        RowMode::Album => {
            cells.push(field_cell(model, state, SortField::Number).into_element());
            cells.push(field_cell(model, state, SortField::Title).into_element());
        }
        RowMode::Playlist => {
            cells.push(field_cell(model, state, SortField::Number).into_element());
            cells.push(view().w(px(tokens::ROW_COVER)).into_element());
            cells.push(field_cell(model, state, SortField::Title).into_element());
            cells.push(field_cell(model, state, SortField::Artist).into_element());
        }
        // The Duplicate Tracks stage draws its own detail column with the
        // evidence line and no sort bar; the arm keeps the header's match
        // exhaustive without inventing a control the stage never mounts.
        RowMode::Duplicate => {
            cells.push(field_cell(model, state, SortField::Title).into_element());
        }
    }
    // The tail mirrors the row's: the playing marker's held-open column,
    // then the duration's box with the Time label on its right edge.
    cells.push(view().w(px(tokens::ROW_MARK_W)).into_element());
    cells.push(field_cell(model, state, SortField::Duration).into_element());

    view()
        .h(px(tokens::HEADER_H))
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .px(px(tokens::SPACE_SM))
        .test_id("sort-header")
        .children(cells)
}

/// The leading cell: the sort menu, and the file order's own statement where
/// the listing has no number column to carry it. Pressing it opens the
/// ten-row menu — the same native popup the row menus use, so a mouse and the
/// keyboard both reach every order.
fn order_control(model: Stored<UiModel>, state: UiState, number_column: bool) -> impl IntoElement {
    let palette = state.palette;
    let sort = state.track_sort;
    let shows_file_order = move || {
        !number_column && matches!(sort.get(), TrackSort::NumberAsc | TrackSort::NumberDesc)
    };
    riff_gui_nsh_theme::ring::tab_ring(
        view()
            .w(px(tokens::FAVORITE_COL_W))
            .h_full()
            .items_center()
            .justify_center()
            .rounded(px(tokens::RADIUS_XS))
            .test_id("track-sort")
            .label(move || {
                tr_args(
                    ComponentsKey::SortAriaNow,
                    &[("label", tr(item_label(sort.get())))],
                )
            })
            .hover_wash()
            .hover(|s| s.bg(move || palette.get().row_hover))
            .on_press(move |event: &PressEvent| {
                open_sort_menu(model, sort.get(), event.page_position);
            })
            .child(
                when(shows_file_order, move || {
                    text(move || tr(file_order_label(sort.get())))
                        .role_label()
                        .text_color(move || palette.get().ink_3)
                        .test_id("track-sort-label")
                        .into_element()
                })
                .otherwise(move || {
                    icon(Icon::Sort, tokens::ICON_MICRO, move || palette.get().ink_3).into_element()
                }),
            ),
        palette,
    )
}

/// One named column, and its press target. The label brightens from `Smoke`
/// to `Bone Dim` and carries the arrow while the field holds the listing.
fn field_cell(model: Stored<UiModel>, state: UiState, field: SortField) -> impl IntoElement {
    let palette = state.palette;
    let sort = state.track_sort;
    let cell = view()
        .h_full()
        .justify_center()
        .rounded(px(tokens::RADIUS_XS));
    let cell = match field.span() {
        FieldSpan::Grow(index) => cell
            .flex_grow(tokens::COLUMN_GROW[index])
            .flex_shrink(1.0)
            .basis(px(0.0)),
        FieldSpan::Number => cell.w(px(tokens::ROW_NUMBER_W)),
        FieldSpan::Duration => cell.w(px(tokens::ROW_DURATION_W)),
    };
    let label = match field.span() {
        FieldSpan::Grow(_) => text(move || label_line(field, sort.get())).truncate(),
        FieldSpan::Number | FieldSpan::Duration => text(move || label_line(field, sort.get()))
            .truncate()
            .text_right(),
    };
    riff_gui_nsh_theme::ring::tab_ring(
        cell.test_id(match field {
            SortField::Number => "header-number",
            SortField::Title => "header-title",
            SortField::Artist => "header-artist",
            SortField::Album => "header-album",
            SortField::Duration => "header-time",
        })
        .label(move || tr_args(ComponentsKey::SortAriaBy, &[("field", tr(field.name()))]))
        .hover_wash()
        .hover(|s| s.bg(move || palette.get().row_hover))
        .on_press(move || set_sort(model, field.pressed(sort.get())))
        .child(label.role_label().text_color(move || {
            if field.holds(sort.get()) {
                palette.get().ink_2
            } else {
                palette.get().ink_3
            }
        })),
        palette,
    )
}

/// The column's name, the arrow beside it while the field holds the listing.
fn label_line(field: SortField, sort: TrackSort) -> String {
    let label = tr(field.label());
    if field.holds(sort) {
        format!("{label} {}", arrow(sort))
    } else {
        label
    }
}

/// [`label_line`] in an explicit locale, for unit tests without a reactive
/// runtime.
#[cfg(test)]
fn label_line_in(locale: &str, field: SortField, sort: TrackSort) -> String {
    let label = crate::i18n::tr_in(locale, field.label(), &[]);
    if field.holds(sort) {
        format!("{label} {}", arrow(sort))
    } else {
        label
    }
}

/// The arrow the listing's direction wears: up for any field's ascending
/// order, down for any reverse.
fn arrow(sort: TrackSort) -> &'static str {
    match sort {
        TrackSort::NumberDesc
        | TrackSort::TitleDesc
        | TrackSort::ArtistDesc
        | TrackSort::AlbumDesc
        | TrackSort::DurationDesc => "\u{2193}",
        _ => "\u{2191}",
    }
}

/// Open the order menu at the press's page position.
fn open_sort_menu(model: Stored<UiModel>, current: TrackSort, at: Point<Points>) {
    drop(popup_menu_at(sort_menu_items(model, current), at));
}

/// The ten rows, the standing order checked. Built on demand: a menu opened
/// twice reads the session's order fresh each time.
#[must_use]
fn sort_menu_items(model: Stored<UiModel>, current: TrackSort) -> Vec<MenuItem> {
    TRACK_SORTS
        .into_iter()
        .map(|sort| {
            MenuItem::new(tr(item_label(sort)))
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

    /// Every field with its two orders, in the header's own order.
    const FIELDS: [(SortField, TrackSort, TrackSort); 5] = [
        (
            SortField::Number,
            TrackSort::NumberAsc,
            TrackSort::NumberDesc,
        ),
        (SortField::Title, TrackSort::TitleAsc, TrackSort::TitleDesc),
        (
            SortField::Artist,
            TrackSort::ArtistAsc,
            TrackSort::ArtistDesc,
        ),
        (SortField::Album, TrackSort::AlbumAsc, TrackSort::AlbumDesc),
        (
            SortField::Duration,
            TrackSort::DurationAsc,
            TrackSort::DurationDesc,
        ),
    ];

    #[test]
    fn the_menu_offers_every_field_in_both_directions() {
        // The two file orders first (the egui control's own vocabulary), then
        // each column's A–Z and Z–A, then time's two directions.
        assert_eq!(
            TRACK_SORTS.map(|sort| crate::i18n::tr_in("en", item_label(sort), &[])),
            [
                "Track No. \u{2191}",
                "Track No. \u{2193}",
                "Title A\u{2013}Z",
                "Title Z\u{2013}A",
                "Artist A\u{2013}Z",
                "Artist Z\u{2013}A",
                "Album A\u{2013}Z",
                "Album Z\u{2013}A",
                "Time \u{2191}",
                "Time \u{2193}",
            ]
        );
    }

    #[test]
    fn the_entity_toggle_names_the_standing_order_and_the_click() {
        // The egui `sort_button`: the label is the direction the rows are
        // already in, the accessible name is what the click will do.
        let label = |key| crate::i18n::tr_in("en", key, &[]);
        let (az, asc_tooltip) = entity_label(false);
        assert_eq!(
            (label(az).as_str(), label(asc_tooltip).as_str()),
            ("A\u{2013}Z", "Sort Z to A")
        );
        let (za, desc_tooltip) = entity_label(true);
        assert_eq!(
            (label(za).as_str(), label(desc_tooltip).as_str()),
            ("Z\u{2013}A", "Sort A to Z")
        );
    }

    #[test]
    fn a_field_press_takes_the_field_and_a_second_press_reverses_it() {
        // From another field's order, the press takes this one ascending;
        // from the field's own ascending order, it reverses.
        for (field, asc, desc) in FIELDS {
            assert_eq!(field.pressed(asc), desc, "{field:?} from its own A–Z");
            assert_eq!(field.pressed(desc), asc, "{field:?} from its own Z–A");
            for (other, other_asc, _) in FIELDS {
                if other != field {
                    assert_eq!(
                        field.pressed(other_asc),
                        asc,
                        "{field:?} pressed from {other:?}'s order takes its own A–Z"
                    );
                }
            }
        }
    }

    #[test]
    fn only_the_field_holding_the_listing_brightens_and_carries_the_arrow() {
        for (field, asc, desc) in FIELDS {
            assert!(field.holds(asc) && field.holds(desc));
            let name = crate::i18n::tr_in("en", field.label(), &[]);
            assert_eq!(label_line_in("en", field, asc), format!("{name} \u{2191}"));
            assert_eq!(label_line_in("en", field, desc), format!("{name} \u{2193}"));
            for (other, other_asc, _) in FIELDS {
                if other != field {
                    assert!(!field.holds(other_asc), "{field:?} does not hold {other:?}");
                    assert_eq!(label_line_in("en", field, other_asc), name);
                }
            }
        }
    }

    #[test]
    fn the_file_order_has_a_short_label_of_its_own() {
        assert_eq!(
            crate::i18n::tr_in("en", file_order_label(TrackSort::NumberAsc), &[]),
            "# \u{2191}"
        );
        assert_eq!(
            crate::i18n::tr_in("en", file_order_label(TrackSort::NumberDesc), &[]),
            "# \u{2193}"
        );
    }
}
