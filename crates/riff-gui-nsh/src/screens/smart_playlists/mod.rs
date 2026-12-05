//! The SMART LISTS stage: the built-in lists' read-only track listings, the
//! saved custom lists' listings, and the custom rule editor. The header of
//! every listing carries its name, its count and the whole-list Play and
//! Shuffle actions; a custom list adds its sort control, Edit, Rename,
//! Duplicate, the shared collection menu, and Delete.
//!
//! Tracks arrive through the bridge signals — the built-in list's detail is
//! rebuilt by the pump, a custom list's rows are read through the seam's
//! bounded window by its virtual list.

use nsh_base::input;
use nsh_base::{MenuButtonItem, SelectItem, SelectValue, menu_button, select};
use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::TrackSort;
use riff_backend::domain::{PlaylistId, Track, TrackId};
use std::sync::Arc;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::components::track_row::{RowMode, TrackRowView, row_of, select_track};
use crate::menus::track::{self, TrackMenuSubject};
use crate::model::OpenedList;
use crate::shell::actions::RowVerb;
use crate::shell::{Focus, Slot, tab_ring};
use crate::theme::icons::{Icon, icon};
use crate::theme::motion::MotionWash;
use crate::theme::type_roles::TypeRole;
use crate::theme::{Palette, tokens};

pub mod date_picker;
pub mod editor;
pub mod rules;

/// The stage: the opened custom list or the opened built-in list. The rule
/// editor is its own shell branch, so it never reaches here; the branches
/// this module serves are the listings.
pub fn stage(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    if matches!(state.nav.get().open, Some(OpenedList::CustomList(_))) {
        custom_list_stage(model, state, focus).into_element()
    } else {
        builtin_stage(model, state, focus).into_element()
    }
}

/// Scroll the focused row into the middle of the list. The effect watches the
/// cursor and the listing's length: a step reveals, and a listing that
/// shrinks re-runs the clamp's landing.
fn reveal(focus: Focus, list: ElementRef, len: impl Fn() -> usize + Copy + 'static) {
    effect(move || {
        let _ = len();
        if let Some(Slot::Stage { column: 0, row }) = focus.slot() {
            list.scroll_to_index(
                u32::try_from(row).unwrap_or(u32::MAX),
                percentage(0.5),
                px(0.0),
                false,
            );
        }
    });
}

/// The built-in list: header over the shared track listing.
fn builtin_stage(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let list = element_ref();
    reveal(focus, list, move || {
        state
            .smart_list_detail
            .get()
            .map_or(0, |detail| detail.tracks.len())
    });
    let listing = {
        view()
            .flex_1()
            .flex_col()
            .test_id("smart-list-stage")
            .child(dynamic(move || builtin_header(model, state)))
            .child(
                virtual_list(
                    move || {
                        state
                            .smart_list_detail
                            .get()
                            .map_or(0, |detail| detail.tracks.len())
                    },
                    move |at| {
                        let detail = state.smart_list_detail;
                        let facts = move || {
                            detail
                                .get()
                                .and_then(|detail| detail.tracks.get(at.index()).cloned())
                                .map_or_else(
                                    || TrackRowView::blank(at.index()),
                                    |track| TrackRowView::of(&track, at.index()),
                                )
                        };
                        // A smart list is an ordered list of chosen tracks:
                        // its rows carry their place, like a playlist's.
                        row_of(model, state, RowMode::Playlist, 0, facts, focus)
                    },
                )
                .estimated_item_size(px(tokens::ROW_H))
                .flex_1()
                .element_ref(&list)
                .test_id("smart-list-list"),
            )
    };
    crate::screens::library::browse::stage_shell(model, state, listing)
}

/// The built-in header: name, count, read-only note, Play and Shuffle.
fn builtin_header(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let Some(detail) = state.smart_list_detail.get() else {
        return view().into_element();
    };
    let name = detail.name.clone();
    let count = detail.tracks.len();
    let play = Arc::clone(&detail.tracks);
    let shuffle = Arc::clone(&detail.tracks);
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .pb(px(tokens::SPACE_MD))
        .test_id("smart-list-header")
        .child(
            text(move || name.clone())
                .role_headline()
                .truncate()
                .text_color(move || palette.get().ink)
                .test_id("smart-list-name"),
        )
        .child(
            text(move || format!("{count} tracks, read-only"))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("smart-list-count"),
        )
        .child(view().flex_1())
        .child(action(
            palette,
            "smart-list-play",
            "Play smart list",
            "Play",
            move || crate::menus::play_batch(model, ids_of(&play)),
        ))
        .child(action(
            palette,
            "smart-list-shuffle",
            "Shuffle smart list",
            "Shuffle",
            move || crate::menus::shuffle_batch(model, ids_of(&shuffle)),
        ))
        .into_element()
}

/// The saved custom list: header with its actions, the rename and delete
/// bands, the settled-action line, and its virtual listing.
fn custom_list_stage(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let list = element_ref();
    reveal(focus, list, move || state.custom_list_total.get());
    let listing = view()
        .flex_1()
        .flex_col()
        .test_id("custom-list-stage")
        .child(dynamic(move || custom_header(model, state)))
        .child(dynamic(move || status_line(state)))
        .child(dynamic(move || rename_band(model, state)))
        .child(dynamic(move || delete_band(model, state)))
        .child(
            virtual_list(
                move || state.custom_list_total.get(),
                move |at| {
                    let id = state.nav.get().custom_list();
                    let facts = move || {
                        let Some(id) = id.clone() else {
                            return TrackRowView::blank(0);
                        };
                        // Read inside the binding: a sort change repaints the
                        // rows in place, and each row re-reads the order it
                        // must draw at.
                        let sort = state.track_sort.get();
                        model
                            .with(|m| {
                                m.rt.session_views
                                    .custom_list_row(&id, sort, None, at.index())
                                    .ok()
                                    .flatten()
                            })
                            .map_or_else(
                                || TrackRowView::blank(at.index()),
                                |track| TrackRowView::of(&track, at.index()),
                            )
                    };
                    // A saved list is an ordered list of chosen tracks: its
                    // rows carry their place, like a playlist's.
                    row_of(model, state, RowMode::Playlist, 0, facts, focus)
                },
            )
            .estimated_item_size(px(tokens::ROW_H))
            .flex_1()
            .element_ref(&list)
            .test_id("custom-list-list"),
        );
    crate::screens::library::browse::stage_shell(model, state, listing)
}

fn custom_header(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let Some(id) = state.nav.get().custom_list() else {
        return view().into_element();
    };
    let name = state
        .custom_lists
        .get()
        .iter()
        .find(|row| row.id == id)
        .map_or_else(|| id.0.clone(), |row| row.name.clone());
    let count = state.custom_list_total.get();
    let sort = state.track_sort.get();
    let edit_id = id.clone();
    let rename_id = id.clone();
    let duplicate_id = id.clone();
    let delete_id = id.clone();
    let play_id = id.clone();
    let shuffle_id = id.clone();
    let more_id = id;
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .pb(px(tokens::SPACE_MD))
        .test_id("custom-list-header")
        .child(
            text(move || name.clone())
                .role_headline()
                .truncate()
                .text_color(move || palette.get().ink)
                .test_id("custom-list-name"),
        )
        .child(
            text(move || format!("{count} tracks"))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("custom-list-count"),
        )
        .child(view().flex_1())
        .child(sort_select(model, palette, state, sort))
        .child(action(palette, "custom-list-play", "Play list", "Play", {
            let id = play_id;
            move || {
                let ids = model.with(|m| {
                    crate::model::custom_list_ids_sorted(&mut m.rt.session_views, &id, sort)
                });
                crate::menus::play_batch(model, ids);
            }
        }))
        .child(action(
            palette,
            "custom-list-shuffle",
            "Shuffle list",
            "Shuffle",
            {
                let id = shuffle_id;
                move || {
                    let ids = model.with(|m| {
                        crate::model::custom_list_ids_sorted(&mut m.rt.session_views, &id, sort)
                    });
                    crate::menus::shuffle_batch(model, ids);
                }
            },
        ))
        .child(icon_action(
            palette,
            "custom-list-edit",
            "Edit rules",
            Icon::List,
            move || editor::edit_list(model, state, edit_id.clone()),
        ))
        .child(icon_action(
            palette,
            "custom-list-rename",
            "Rename list",
            Icon::Pencil,
            move || begin_rename(state, &rename_id),
        ))
        .child(icon_action(
            palette,
            "custom-list-duplicate",
            "Duplicate list",
            Icon::Plus,
            move || duplicate(model, state, &duplicate_id),
        ))
        .child(more_action(model, palette, more_id))
        .child(icon_action(
            palette,
            "custom-list-delete",
            "Delete list",
            Icon::Trash,
            move || request_delete(model, state, &delete_id),
        ))
        .into_element()
}

/// The listing's sort control: the current order's word as a chip, opening
/// the four orders the Library's track listings share.
fn sort_select(
    model: Stored<UiModel>,
    palette: Signal<Palette>,
    state: UiState,
    current: TrackSort,
) -> impl IntoElement {
    select()
        .items(vec![
            SelectItem::new("number_asc", "Track order"),
            SelectItem::new("number_desc", "Track order (reversed)"),
            SelectItem::new("title_asc", "Title A-Z"),
            SelectItem::new("title_desc", "Title Z-A"),
            SelectItem::new("artist_asc", "Artist A-Z"),
            SelectItem::new("artist_desc", "Artist Z-A"),
            SelectItem::new("album_asc", "Album A-Z"),
            SelectItem::new("album_desc", "Album Z-A"),
            SelectItem::new("time_asc", "Time (short first)"),
            SelectItem::new("time_desc", "Time (long first)"),
        ])
        .value(SelectValue::Controlled(Some(SharedString::from(sort_id(
            current,
        )))))
        .accessibility_label("Sort")
        .trigger(sort_chip(palette, sort_label(current).to_owned()))
        .on_change(move |value: &Option<SharedString>| {
            let Some(sort) = value.as_deref().and_then(sort_of) else {
                return;
            };
            // The session owns the listing order (the pump reads it to size
            // and reset the custom listing); the signal is the same fact
            // mirrored for this frame's rows and chip.
            model.with(|m| m.rt.library.lock_or_recover().track_sort = sort);
            state.track_sort.set(sort);
        })
}

fn sort_chip(palette: Signal<Palette>, label: String) -> impl IntoElement {
    view()
        .test_id("custom-list-sort")
        .label(label.clone())
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XS))
        .px(px(tokens::SPACE_SM))
        .py(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_SM))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().border)
        .bg(move || palette.get().surface_2)
        .hover_wash()
        .hover(|s| s.bg(move || palette.get().surface_3))
        .child(
            text(label)
                .role_label()
                .text_color(move || palette.get().ink_2),
        )
        .child(
            text("▾")
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
}

/// The whole-list menu's handle: the shared collection menu (Play, Play Next,
/// Add to Queue, Shuffle) over every Track the list matches. A `MenuButton`
/// opens the platform's menu from a press, which is the machinery a
/// press-opened popup cannot use.
fn more_action(
    model: Stored<UiModel>,
    palette: Signal<Palette>,
    id: PlaylistId,
) -> impl IntoElement {
    let target = crate::menus::CollectionTarget::CustomList(id);
    menu_button()
        .items(vec![
            MenuButtonItem::new("play", "Play"),
            MenuButtonItem::new("play_next", "Play Next"),
            MenuButtonItem::new("add_to_queue", "Add to Queue"),
            MenuButtonItem::new("shuffle", "Shuffle"),
        ])
        .on_select(move |choice: &SharedString| match choice.as_ref() {
            "play" => crate::menus::play_batch(
                model,
                model.with(|m| target.track_ids(&mut m.rt.session_views)),
            ),
            "play_next" => {
                let tracks = model.with(|m| target.track_ids(&mut m.rt.session_views));
                crate::menus::play_next_batch(model, &tracks);
            }
            "add_to_queue" => crate::menus::add_batch_to_queue(
                model,
                model.with(|m| target.track_ids(&mut m.rt.session_views)),
            ),
            "shuffle" => crate::menus::shuffle_batch(
                model,
                model.with(|m| target.track_ids(&mut m.rt.session_views)),
            ),
            _ => {}
        })
        .test_id("custom-list-more")
        .accessibility_label("More list actions")
        .px(px(tokens::SPACE_SM))
        .py(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_FULL))
        .hover_wash()
        .hover(|s| s.bg(move || palette.get().row_hover))
        .child(
            text("…")
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
}

/// The settled action's line: a duplicate or a failed read reports the
/// store's own sentence here, under the header.
fn status_line(state: UiState) -> AnyElement {
    let palette = state.palette;
    match state.smart_status.get() {
        Some(status) => text(status)
            .role_label()
            .text_color(move || palette.get().error)
            .test_id("custom-list-status")
            .into_element(),
        None => view().into_element(),
    }
}

/// The rename band: a prefilled name field and Save/Cancel, with the built-in
/// rule's or the store's refusal under it.
fn rename_band(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    if !state.smart_renaming.get() {
        return view().into_element();
    }
    let draft = state.smart_rename_draft;
    let write = draft;
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .pb(px(tokens::SPACE_MD))
        .test_id("custom-list-rename-band")
        .child(
            input()
                .value(draft)
                .on_change(move |text: &str| write.set(text.to_owned()))
                .placeholder("List name")
                .test_id("custom-list-rename-input")
                .label("List name")
                .role_body()
                .w(px(tokens::EDITOR_WELL_W))
                .p(px(tokens::SPACE_SM))
                .rounded(px(tokens::RADIUS_SM))
                .bg(move || palette.get().surface_2)
                .text_color(move || palette.get().ink),
        )
        .child(
            view()
                .flex_row()
                .gap(px(tokens::SPACE_SM))
                .child(action(
                    palette,
                    "custom-list-rename-save",
                    "Save name",
                    "Save",
                    move || commit_rename(model, state),
                ))
                .child(action(
                    palette,
                    "custom-list-rename-cancel",
                    "Cancel",
                    "Cancel",
                    move || cancel_rename(state),
                )),
        )
        .child(dynamic(move || rename_error_line(state)))
        .into_element()
}

fn rename_error_line(state: UiState) -> AnyElement {
    let palette = state.palette;
    match state.smart_rename_error.get() {
        Some(reason) => text(reason)
            .role_label()
            .text_color(move || palette.get().error)
            .test_id("custom-list-rename-error")
            .into_element(),
        None => view().into_element(),
    }
}

/// Open the rename band, prefilled with the list's current name.
pub(crate) fn begin_rename(state: UiState, id: &PlaylistId) {
    let name = state
        .custom_lists
        .get()
        .iter()
        .find(|row| &row.id == id)
        .map_or_else(|| id.0.clone(), |row| row.name.clone());
    state.smart_rename_draft.set(name);
    state.smart_rename_error.set(None);
    state.smart_delete_confirm.set(false);
    state.smart_renaming.set(true);
}

fn cancel_rename(state: UiState) {
    state.smart_renaming.set(false);
    state.smart_rename_draft.set(String::new());
    state.smart_rename_error.set(None);
}

/// Rename: trim, the built-in rule, then the store's own decision.
fn commit_rename(model: Stored<UiModel>, state: UiState) {
    let Some(id) = state.nav.get().custom_list() else {
        return;
    };
    let name = match crate::model::judged_name(&state.smart_rename_draft.get(), "Enter a list name")
    {
        Ok(name) => name,
        Err(reason) => {
            state.smart_rename_error.set(Some(reason));
            return;
        }
    };
    match model.with(|m| m.rt.library_mutations.rename_smart_playlist(&id, &name)) {
        Ok(true) => cancel_rename(state),
        Ok(false) => state
            .smart_rename_error
            .set(Some("That list no longer exists".to_owned())),
        Err(e) => state.smart_rename_error.set(Some(e.to_string())),
    }
}

/// Copy the list through the store, then open the copy — the sidebar row's
/// Duplicate and the header's duplicate control share this one path.
pub(crate) fn duplicate(model: Stored<UiModel>, state: UiState, id: &PlaylistId) {
    match model.with(|m| m.rt.library_mutations.duplicate_smart_playlist(id)) {
        Ok(Some(new_id)) => {
            state.smart_status.set(None);
            editor::close(state);
            editor::open_list(model, state, new_id);
        }
        Ok(None) => state
            .smart_status
            .set(Some("That list no longer exists".to_owned())),
        Err(e) => state.smart_status.set(Some(e.to_string())),
    }
}

/// Ask for the delete confirmation on the list, opening it first when it is
/// not the one on stage. The band itself is the one delete path.
pub(crate) fn request_delete(model: Stored<UiModel>, state: UiState, id: &PlaylistId) {
    let open = state.nav.get().custom_list().as_ref() == Some(id);
    editor::close(state);
    if !open {
        editor::open_list(model, state, id.clone());
    }
    state.smart_renaming.set(false);
    state.smart_delete_confirm.set(true);
}

fn sort_id(sort: TrackSort) -> &'static str {
    match sort {
        TrackSort::NumberAsc => "number_asc",
        TrackSort::NumberDesc => "number_desc",
        TrackSort::TitleAsc => "title_asc",
        TrackSort::TitleDesc => "title_desc",
        TrackSort::ArtistAsc => "artist_asc",
        TrackSort::ArtistDesc => "artist_desc",
        TrackSort::AlbumAsc => "album_asc",
        TrackSort::AlbumDesc => "album_desc",
        TrackSort::DurationAsc => "time_asc",
        TrackSort::DurationDesc => "time_desc",
    }
}

fn sort_of(id: &str) -> Option<TrackSort> {
    match id {
        "number_asc" => Some(TrackSort::NumberAsc),
        "number_desc" => Some(TrackSort::NumberDesc),
        "title_asc" => Some(TrackSort::TitleAsc),
        "title_desc" => Some(TrackSort::TitleDesc),
        "artist_asc" => Some(TrackSort::ArtistAsc),
        "artist_desc" => Some(TrackSort::ArtistDesc),
        "album_asc" => Some(TrackSort::AlbumAsc),
        "album_desc" => Some(TrackSort::AlbumDesc),
        "time_asc" => Some(TrackSort::DurationAsc),
        "time_desc" => Some(TrackSort::DurationDesc),
        _ => None,
    }
}

fn sort_label(sort: TrackSort) -> &'static str {
    match sort {
        TrackSort::NumberAsc => "Track order",
        TrackSort::NumberDesc => "Track order (reversed)",
        TrackSort::TitleAsc => "Title A-Z",
        TrackSort::TitleDesc => "Title Z-A",
        TrackSort::ArtistAsc => "Artist A-Z",
        TrackSort::ArtistDesc => "Artist Z-A",
        TrackSort::AlbumAsc => "Album A-Z",
        TrackSort::AlbumDesc => "Album Z-A",
        TrackSort::DurationAsc => "Time (short first)",
        TrackSort::DurationDesc => "Time (long first)",
    }
}

fn delete_band(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    if !state.smart_delete_confirm.get() {
        return view().into_element();
    }
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .pb(px(tokens::SPACE_MD))
        .test_id("custom-list-delete-band")
        .child(
            text("Delete this smart list? Your library is untouched.")
                .flex_1()
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
        .child(action(
            palette,
            "custom-list-delete-confirm",
            "Delete list",
            "Delete",
            move || editor::delete_open(model, state),
        ))
        .child(action(
            palette,
            "custom-list-delete-cancel",
            "Keep list",
            "Cancel",
            move || state.smart_delete_confirm.set(false),
        ))
        .into_element()
}

fn action(
    palette: Signal<crate::theme::Palette>,
    id: &'static str,
    label: &'static str,
    text_label: &'static str,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    tab_ring(
        view()
            .on_press(on_press)
            .test_id(id)
            .label(label)
            .px(px(tokens::SPACE_SM))
            .py(px(tokens::SPACE_XS))
            .rounded(px(tokens::RADIUS_SM))
            .hover_wash()
            .hover(|s| s.bg(move || palette.get().row_hover))
            .child(
                text(text_label)
                    .role_label()
                    .text_color(move || palette.get().ink_2),
            ),
        palette,
    )
}

fn icon_action(
    palette: Signal<crate::theme::Palette>,
    id: &'static str,
    label: &'static str,
    glyph: Icon,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    tab_ring(
        view()
            .on_press(on_press)
            .test_id(id)
            .label(label)
            .p(px(tokens::SPACE_SM))
            .rounded(px(tokens::RADIUS_FULL))
            .hover_wash()
            .hover(|s| s.bg(move || palette.get().row_hover))
            .child(icon(glyph, tokens::ICON_INLINE, move || {
                palette.get().ink_2
            })),
        palette,
    )
}

fn ids_of(tracks: &[Track]) -> Vec<TrackId> {
    tracks.iter().map(|track| track.id.clone()).collect()
}

/// One built-in smart-list row's keyboard verbs. The row is resolved through
/// the detail the stage renders; the list's order is rule-derived, so there
/// is no reorder or removal verb.
pub(crate) fn builtin_entry_verb(
    model: Stored<UiModel>,
    state: UiState,
    row: usize,
    verb: RowVerb,
) {
    let Some(track) = state
        .smart_list_detail
        .get_untracked()
        .and_then(|detail| detail.tracks.get(row).cloned())
    else {
        return;
    };
    smart_track_verb(model, &track, verb);
}

/// One custom smart-list row's keyboard verbs. The row is read through the
/// same bounded listing the stage draws from; its order is rule- or
/// sort-derived, so there is no reorder or removal verb.
pub(crate) fn custom_entry_verb(
    model: Stored<UiModel>,
    state: UiState,
    id: &PlaylistId,
    row: usize,
    verb: RowVerb,
) {
    let sort = state.track_sort.get_untracked();
    let Some(track) = model.with(|m| {
        m.rt.session_views
            .custom_list_row(id, sort, None, row)
            .ok()
            .flatten()
    }) else {
        return;
    };
    smart_track_verb(model, &track, verb);
}

/// The verbs a smart-list track row shares with every other track row:
/// activate, play, play next, add to queue and the context menu. Reorder and
/// removal do not exist for a rule- or sort-derived list.
fn smart_track_verb(model: Stored<UiModel>, track: &Track, verb: RowVerb) {
    match verb {
        RowVerb::Activate => select_track(model, track.id.clone()),
        RowVerb::Play => track::play(model, track.id.clone()),
        RowVerb::PlayNext => track::play_next(model, track.id.clone()),
        RowVerb::AddToQueue => track::add_to_queue(model, track.id.clone()),
        RowVerb::Menu => {
            select_track(model, track.id.clone());
            let subject = TrackMenuSubject {
                id: track.id.clone(),
                favorite: track.favorite,
                resolved: true,
                playlist: None,
                entry_position: None,
            };
            drop(nsh_core::element::desktop::popup_menu(
                track::track_menu_items(model, &subject),
            ));
        }
        RowVerb::ReorderUp | RowVerb::ReorderDown | RowVerb::Remove => {}
    }
}
