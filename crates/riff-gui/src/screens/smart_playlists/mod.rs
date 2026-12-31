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
use riff_backend::app::state::{LibrarySection, TrackSort};
use riff_backend::domain::messages::{Key, LibraryKey, MenusKey, ModelKey, ShellKey, SmartKey};
use riff_backend::domain::{PlaylistId, SmartPlaylistKind, Track, TrackId};
use std::sync::Arc;

use crate::shell::Focus;
use crate::shell::sidebar::{self, SidebarTarget};
use riff_gui_bridge::UiModel;
use riff_gui_bridge::rows::row_of;
use riff_gui_bridge::state::UiState;
use riff_gui_components::empty_state;
use riff_gui_components::track_row::{RowMode, TrackRowView};
use riff_gui_model::OpenedList;
use riff_gui_model::i18n::{error_text, tr, tr_args};
use riff_gui_model::intent::RowVerb;
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::ring::tab_ring;
use riff_gui_theme::type_roles::TypeRole;
use riff_gui_theme::{Palette, tokens};

pub mod editor;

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

/// The built-in list: header over the shared track listing.
fn builtin_stage(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let list = element_ref();
    crate::shell::reveal_focused_row(
        focus,
        list,
        || 0,
        move || {
            state
                .smart_list_detail
                .get()
                .map_or(0, |detail| detail.tracks.len())
        },
    );
    let listing = {
        view()
            .flex_1()
            .flex_col()
            .test_id("smart-list-stage")
            .child(dynamic(move || builtin_header(model, state)))
            .child(
                nsh_core::element::list(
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
                                    |track| {
                                        riff_gui_bridge::rows::track_row_of(
                                            model,
                                            &track,
                                            at.index(),
                                        )
                                    },
                                )
                        };
                        // A smart list is an ordered list of chosen tracks:
                        // its rows carry their place, like a playlist's.
                        row_of(
                            model,
                            state,
                            RowMode::Playlist,
                            facts,
                            focus.row_focus(0),
                            None,
                        )
                    },
                )
                .estimated_item_size(px(tokens::ROW_H))
                .flex_1()
                .element_ref(&list)
                .test_id("smart-list-list")
                .empty(builtin_empty(model, state)),
            )
    };
    crate::screens::library::browse::stage_shell(state.palette, listing)
}

/// The built-in listing's empty block: the kind's own words, and the one
/// action that lands on the place its next step lives. A list is empty either
/// because the library has no tracks yet — then Settings' Library page is the
/// next step — or because its rules exclude what the library holds, when
/// browsing every track is.
fn builtin_empty(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let Some(kind) = state.nav.get().smart_list() else {
        return view().into_element();
    };
    let library_empty = state.sidebar.get().tracks == 0;
    let (title, hint) = builtin_empty_copy(kind, library_empty);
    let add_folder = library_empty
        && matches!(
            kind,
            SmartPlaylistKind::RecentlyAdded | SmartPlaylistKind::NeverPlayed
        );
    let (action_label, action_text): (Key, Key) = if add_folder {
        (
            SmartKey::EmptyAddMusicFolder.into(),
            SmartKey::EmptyAddMusicFolder.into(),
        )
    } else {
        (
            LibraryKey::BrowseAllTracks.into(),
            LibraryKey::BrowseAllTracks.into(),
        )
    };
    empty_state::state_with_action(
        palette,
        tr(title),
        move || tr(hint),
        move || {
            action(
                palette,
                "smart-list-empty-browse",
                action_label,
                action_text,
                false,
                move || {
                    if add_folder {
                        crate::screens::settings::open_library(model, state);
                    } else {
                        sidebar::apply(model, SidebarTarget::Section(LibrarySection::AllTracks));
                    }
                },
            )
            .into_element()
        },
    )
    .into_element()
}

/// The empty copy each built-in list says instead of nothing. `library_empty`
/// keeps the words and the action in agreement: a track-less library is
/// pointed at Settings, an empty window over a populated one at Browse All.
fn builtin_empty_copy(kind: SmartPlaylistKind, library_empty: bool) -> (Key, Key) {
    match kind {
        SmartPlaylistKind::Favorites => (
            SmartKey::EmptyFavoritesTitle.into(),
            SmartKey::EmptyFavoritesHint.into(),
        ),
        SmartPlaylistKind::RecentlyAdded if library_empty => (
            SmartKey::EmptyNothingAddedYet.into(),
            SmartKey::EmptyAddFolderHint.into(),
        ),
        SmartPlaylistKind::RecentlyAdded => (
            SmartKey::EmptyNothingAddedRecently.into(),
            SmartKey::EmptyNothingAddedRecentlyHint.into(),
        ),
        SmartPlaylistKind::MostPlayed | SmartPlaylistKind::RecentlyPlayed => (
            SmartKey::EmptyNoPlaysTitle.into(),
            SmartKey::EmptyNoPlaysHint.into(),
        ),
        SmartPlaylistKind::NeverPlayed if library_empty => (
            LibraryKey::NoTracksYet.into(),
            SmartKey::EmptyAddFolderHint.into(),
        ),
        SmartPlaylistKind::NeverPlayed => (
            SmartKey::EmptyNoUnplayedTitle.into(),
            SmartKey::EmptyNoUnplayedHint.into(),
        ),
        SmartPlaylistKind::LostGems => (
            SmartKey::EmptyLostGemsTitle.into(),
            SmartKey::EmptyLostGemsHint.into(),
        ),
    }
}

/// The built-in header: name, count, read-only note, Play and Shuffle.
fn builtin_header(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let Some(detail) = state.smart_list_detail.get() else {
        return view().into_element();
    };
    let name = detail.name;
    let kind = detail.kind;
    let shown = detail.tracks.len();
    let total = state
        .sidebar
        .get()
        .smart_lists
        .iter()
        .find(|(list, _)| *list == kind)
        .map_or(shown, |(_, total)| *total)
        .max(shown);
    let count_line = if total > shown {
        tr_args(
            SmartKey::HeaderShowingOf,
            &[
                ("shown", shown.to_string()),
                ("tracks", riff_gui_model::track_word(total)),
            ],
        )
    } else {
        tr_args(
            SmartKey::HeaderReadOnly,
            &[("tracks", riff_gui_model::track_word(total))],
        )
    };
    let play = Arc::clone(&detail.tracks);
    let shuffle = Arc::clone(&detail.tracks);
    // A list with no tracks has nothing to play or shuffle: the header's two
    // verbs dim and take no press instead of starting an empty batch.
    let empty = play.is_empty();
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .pb(px(tokens::SPACE_MD))
        .test_id("smart-list-header")
        .child(
            text(move || tr(name))
                .role_headline()
                .truncate()
                .text_color(move || palette.get().ink)
                .test_id("smart-list-name"),
        )
        .child(
            text(move || count_line.clone())
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("smart-list-count"),
        )
        .child(view().flex_1())
        .child(action(
            palette,
            "smart-list-play",
            SmartKey::ActionPlaySmartList,
            ShellKey::ActionPlay,
            empty,
            move || riff_gui_bridge::menus::play_batch(model, ids_of(&play)),
        ))
        .child(action(
            palette,
            "smart-list-shuffle",
            SmartKey::ActionShuffleSmartList,
            MenusKey::ItemShuffle,
            empty,
            move || riff_gui_bridge::menus::shuffle_batch(model, ids_of(&shuffle)),
        ))
        .into_element()
}

/// The saved custom list: header with its actions, the rename and delete
/// bands, the settled-action line, and its virtual listing.
fn custom_list_stage(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let list = element_ref();
    crate::shell::reveal_focused_row(focus, list, || 0, move || state.custom_list_total.get());
    let listing = view()
        .flex_1()
        .flex_col()
        .test_id("custom-list-stage")
        .child(dynamic(move || custom_header(model, state)))
        .child(dynamic(move || status_line(state)))
        .child(dynamic(move || rename_band(model, state)))
        .child(dynamic(move || delete_band(model, state)))
        .child(
            nsh_core::element::list(
                move || state.custom_list_total.get(),
                move |at| {
                    let id = state.nav.get().custom_list();
                    let facts = move || {
                        let Some(id) = id.clone() else {
                            return TrackRowView::blank(0);
                        };
                        // Read inside the binding: a sort change repaints the
                        // rows in place, and each row re-reads the order it
                        // must draw at. The Library generation is read for
                        // the same reason: a committed mutation (the favorite
                        // toggle is the standing case) moves the columns'
                        // facts, and the projection's generation key is what
                        // makes the re-read fresh.
                        let sort = state.track_sort.get();
                        let _ = state.library_revision.get();
                        model
                            .with(|m| {
                                m.rt.session_views
                                    .custom_list_row(&id, sort, None, at.index())
                                    .ok()
                                    .flatten()
                            })
                            .map_or_else(
                                || TrackRowView::blank(at.index()),
                                |track| {
                                    riff_gui_bridge::rows::track_row_of(model, &track, at.index())
                                },
                            )
                    };
                    // A saved list is an ordered list of chosen tracks: its
                    // rows carry their place, like a playlist's.
                    row_of(
                        model,
                        state,
                        RowMode::Playlist,
                        facts,
                        focus.row_focus(0),
                        None,
                    )
                },
            )
            .estimated_item_size(px(tokens::ROW_H))
            .flex_1()
            .element_ref(&list)
            .test_id("custom-list-list")
            .empty(custom_empty(model, state)),
        );
    crate::screens::library::browse::stage_shell(state.palette, listing)
}

/// The custom listing's empty block: no rule matched, and the editor is the
/// one place the rules are widened.
fn custom_empty(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let Some(id) = state.nav.get().custom_list() else {
        return view().into_element();
    };
    empty_state::state_with_action(
        palette,
        tr(SmartKey::EmptyCustomTitle),
        || tr(SmartKey::EmptyCustomHint),
        move || {
            let id = id.clone();
            action(
                palette,
                "custom-list-empty-edit",
                SmartKey::EmptyCustomEditAria,
                ShellKey::SidebarMenuEdit,
                false,
                move || editor::edit_list(model, state, id.clone()),
            )
            .into_element()
        },
    )
    .into_element()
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
    let play_id = id.clone();
    // An empty list has nothing to play: the header's verb dims and takes no
    // press rather than starting a batch of no tracks.
    let empty = count == 0;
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
            text(move || riff_gui_model::track_word(count))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("custom-list-count"),
        )
        .child(view().flex_1())
        .child(sort_select(model, palette, state, sort))
        .child(action(
            palette,
            "custom-list-play",
            SmartKey::ActionPlayList,
            ShellKey::ActionPlay,
            empty,
            {
                let id = play_id;
                move || {
                    let ids = model.with(|m| {
                        riff_gui_model::custom_list_ids_sorted(&mut m.rt.session_views, &id, sort)
                    });
                    riff_gui_bridge::menus::play_batch(model, ids);
                }
            },
        ))
        .child(more_action(model, state, palette, id))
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
        .items(
            riff_gui_components::sort_header::TRACK_SORTS
                .iter()
                .map(|sort| SelectItem::new(sort_id(*sort), tr(sort_label(*sort))))
                .collect::<Vec<_>>(),
        )
        .value(SelectValue::Controlled(Some(SharedString::from(sort_id(
            current,
        )))))
        .accessibility_label(tr(SmartKey::SortAria))
        .trigger(sort_chip(palette, tr(sort_label(current))))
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

/// The header's one overflow: the list's collection actions and its edit
/// verbs, so the row keeps Play and the sort chip visible and nothing is
/// duplicated. A `MenuButton` opens the platform's menu from a press, which
/// is the machinery a press-opened popup cannot use.
fn more_action(
    model: Stored<UiModel>,
    state: UiState,
    palette: Signal<Palette>,
    id: PlaylistId,
) -> impl IntoElement {
    let target = riff_gui_bridge::menus::CollectionTarget::CustomList(id.clone());
    let edit_id = id.clone();
    let rename_id = id.clone();
    let duplicate_id = id.clone();
    let delete_id = id;
    menu_button()
        .items(vec![
            MenuButtonItem::new("play_next", tr(MenusKey::ItemPlayNext)),
            MenuButtonItem::new("add_to_queue", tr(MenusKey::ItemAddToQueue)),
            MenuButtonItem::new("shuffle", tr(MenusKey::ItemShuffle)),
            MenuButtonItem::new("edit", tr(SmartKey::ActionEditRules)),
            MenuButtonItem::new("rename", tr(SmartKey::ActionRenameList)),
            MenuButtonItem::new("duplicate", tr(SmartKey::ActionDuplicateList)),
            MenuButtonItem::new("delete", tr(SmartKey::ActionDeleteList)).destructive(true),
        ])
        .on_select(move |choice: &SharedString| match choice.as_ref() {
            "play_next" => {
                let tracks = model.with(|m| target.track_ids(&mut m.rt.session_views));
                riff_gui_bridge::menus::play_next_batch(model, &tracks);
            }
            "add_to_queue" => riff_gui_bridge::menus::add_batch_to_queue(
                model,
                model.with(|m| target.track_ids(&mut m.rt.session_views)),
            ),
            "shuffle" => riff_gui_bridge::menus::shuffle_batch(
                model,
                model.with(|m| target.track_ids(&mut m.rt.session_views)),
            ),
            "edit" => editor::edit_list(model, state, edit_id.clone()),
            "rename" => begin_rename(state, &rename_id),
            "duplicate" => duplicate(model, state, &duplicate_id),
            "delete" => request_delete(model, state, &delete_id),
            _ => {}
        })
        .test_id("custom-list-more")
        .accessibility_label(tr(SmartKey::ActionMoreListActions))
        .px(px(tokens::SPACE_SM))
        .py(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_FULL))
        .hover_wash()
        .hover(|s| s.bg(move || palette.get().row_hover))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(transparent_black())
        .focus_visible(move |s| s.border_color(move || palette.get().focus_ring))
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
        .child(tab_ring(
            input()
                .value(draft)
                .on_change(move |text: &str| write.set(text.to_owned()))
                // The pencil opens this band to be typed in: the field takes
                // the focus as it appears, so the name can be edited at once.
                .auto_focus(true)
                .placeholder(tr(SmartKey::RenameListName))
                .test_id("custom-list-rename-input")
                .label(tr(SmartKey::RenameListName))
                .role_body()
                .w(px(tokens::EDITOR_NAME_W))
                .p(px(tokens::SPACE_SM))
                .rounded(px(tokens::RADIUS_SM))
                .bg(move || palette.get().surface_2)
                .text_color(move || palette.get().ink),
            palette,
        ))
        .child(
            view()
                .flex_row()
                .gap(px(tokens::SPACE_SM))
                .child(action(
                    palette,
                    "custom-list-rename-save",
                    LibraryKey::SaveName,
                    LibraryKey::Save,
                    false,
                    move || commit_rename(model, state),
                ))
                .child(action(
                    palette,
                    "custom-list-rename-cancel",
                    ShellKey::SidebarCancel,
                    ShellKey::SidebarCancel,
                    false,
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
    let name =
        match riff_gui_model::judged_name(&state.smart_rename_draft.get(), ModelKey::EnterListName)
        {
            Ok(name) => name,
            Err(reason) => {
                state.smart_rename_error.set(Some(reason.render()));
                return;
            }
        };
    match model.with(|m| m.rt.library_mutations.rename_smart_playlist(&id, &name)) {
        Ok(true) => cancel_rename(state),
        Ok(false) => state
            .smart_rename_error
            .set(Some(tr(SmartKey::StatusListNoLongerExists))),
        Err(e) => state
            .smart_rename_error
            .set(Some(error_text(&e.to_detail()))),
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
            .set(Some(tr(SmartKey::StatusListNoLongerExists))),
        Err(e) => state.smart_status.set(Some(error_text(&e.to_detail()))),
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

fn sort_label(sort: TrackSort) -> SmartKey {
    match sort {
        TrackSort::NumberAsc => SmartKey::SortTrackOrder,
        TrackSort::NumberDesc => SmartKey::SortTrackOrderReversed,
        TrackSort::TitleAsc => SmartKey::SortTitleAsc,
        TrackSort::TitleDesc => SmartKey::SortTitleDesc,
        TrackSort::ArtistAsc => SmartKey::SortArtistAsc,
        TrackSort::ArtistDesc => SmartKey::SortArtistDesc,
        TrackSort::AlbumAsc => SmartKey::SortAlbumAsc,
        TrackSort::AlbumDesc => SmartKey::SortAlbumDesc,
        TrackSort::DurationAsc => SmartKey::SortTimeAsc,
        TrackSort::DurationDesc => SmartKey::SortTimeDesc,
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
            text(tr(SmartKey::DeleteConfirm))
                .flex_1()
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
        .child(action(
            palette,
            "custom-list-delete-confirm",
            SmartKey::ActionDeleteList,
            ShellKey::SidebarMenuDelete,
            false,
            move || editor::delete_open(model, state),
        ))
        .child(action(
            palette,
            "custom-list-delete-cancel",
            SmartKey::DeleteKeepList,
            ShellKey::SidebarCancel,
            false,
            move || state.smart_delete_confirm.set(false),
        ))
        .into_element()
}

fn action(
    palette: Signal<riff_gui_theme::Palette>,
    id: &'static str,
    label: impl Into<Key>,
    text_label: impl Into<Key>,
    disabled: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let label = tr(label);
    let text_label = tr(text_label);
    tab_ring(
        view()
            .on_press(on_press)
            .test_id(id)
            .label(label)
            .disabled(disabled)
            .px(px(tokens::SPACE_SM))
            .py(px(tokens::SPACE_XS))
            .rounded(px(tokens::RADIUS_SM))
            .hover_wash()
            .hover(|s| s.bg(move || palette.get().row_hover))
            .child(text(text_label).role_label().text_color(move || {
                if disabled {
                    palette.get().ink_3
                } else {
                    palette.get().ink_2
                }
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
    crate::shell::actions::track_verb(model, &track, verb);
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
    crate::shell::actions::track_verb(model, &track, verb);
}
