//! The user playlist stage: the list and its detail in one surface — header
//! (name, count, play actions, rename and delete), the entry rows in playlist
//! order, and the missing entries listed with the egui row's `(missing)`
//! treatment. A drag on a row reorders the list, committed as one store
//! transaction; playback skips dangling entries.
//!
//! The detail arrives through [`UiState::playlist_detail`], rebuilt by the
//! pump when the playlist or Library generation moves, so a rename, a
//! removal or a reorder lands without a rescan. The listing shares the stage
//! frame with every other track-row stage, so the inspector's tag editor
//! opens on a playlist entry like it does on a library row.

use nsh_base::input;
use std::path::Path;

use nsh_core::element::desktop::popup_menu_at;
use nsh_core::prelude::*;
use riff_backend::app::events::NoticeSeverity;
use riff_backend::app::state::LibrarySection;
use riff_backend::domain::messages::{DetailMessage, LibraryKey, MenusKey, ModelKey, ShellKey};
use riff_backend::domain::{PlaylistId, TrackId};

use riff_gui_bridge::UiModel;
use riff_gui_bridge::menus::track::{self, TrackMenuSubject};
use riff_gui_bridge::rows::{row_of, select_track, track_row_of};
use riff_gui_bridge::state::UiState;
use riff_gui_components::button::{self, Density, Weight};
use riff_gui_components::empty_state;
use riff_gui_components::track_row::{RowMode, TrackRowView, sequence_cell};
use riff_gui_model::i18n::{error_text, tr};
use riff_gui_model::intent::RowVerb;
use riff_gui_model::{PlaylistDetail, PlaylistRowView};
use riff_gui_shell::sidebar::{self, SidebarTarget};
use riff_gui_shell::{Focus, Slot};
use riff_gui_theme::icons::{Icon, icon};
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::ring::tab_ring;
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

/// The stage: header, rename/confirm bands, the rows. `focus` is the shell's
/// traversal: every entry, the dangling ones included, paints the cursor
/// ring and reveals on a step.
pub fn stage(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let list = element_ref();
    riff_gui_shell::reveal_focused_row(
        focus,
        list,
        || 0,
        move || {
            state
                .playlist_detail
                .get()
                .map_or(0, |detail| detail.rows.len())
        },
    );
    let palette = state.palette;
    crate::screens::library::browse::stage_frame(
        palette,
        "playlist-stage",
        view()
            .flex_1()
            .flex_col()
            .child(dynamic(move || header(model, state)))
            .child(dynamic(move || rename_band(model, state)))
            .child(dynamic(move || delete_band(model, state)))
            .child(dynamic(move || body(model, state, focus, list))),
    )
}

/// The Playlists stage with no playlist to show: `No playlists yet` with
/// guidance and no action. The New Playlist control lives in the pane, so
/// the stage never duplicates it.
pub fn empty_stage(_model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    crate::screens::library::browse::stage_frame(
        palette,
        "playlists-empty-stage",
        view()
            .flex_1()
            .flex_col()
            .p(px(tokens::SPACE_LG))
            .child(empty_state::state_with_glyph(
                palette,
                Icon::List,
                tr(MenusKey::ItemNoPlaylistsYet),
                || tr(LibraryKey::NoPlaylistsHint),
            )),
    )
}

/// The header: name and count on the left, the actions on the right.
fn header(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let Some(detail) = state.playlist_detail.get() else {
        return view().into_element();
    };
    let count = detail.rows.len();
    let playable = valid_ids(&detail);
    let empty = playable.is_empty();
    let play_detail = detail.clone();
    let shuffle_detail = detail.clone();
    let rename_name = detail.name.clone();
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .px(px(tokens::SPACE_LG))
        .py(px(tokens::SPACE_MD))
        .test_id("playlist-header")
        .child(
            text(move || detail.name.clone())
                .role_headline()
                .truncate()
                .text_color(move || palette.get().ink)
                .test_id("playlist-name"),
        )
        .child(
            text(move || riff_gui_model::track_word(count))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("playlist-count"),
        )
        .child(view().flex_1())
        .child(header_action(
            palette,
            "playlist-play",
            tr(LibraryKey::PlayPlaylist),
            tr(ShellKey::ActionPlay),
            empty,
            move || riff_gui_bridge::menus::play_batch(model, valid_ids(&play_detail)),
        ))
        .child(header_action(
            palette,
            "playlist-shuffle",
            tr(LibraryKey::ShufflePlaylist),
            tr(MenusKey::ItemShuffle),
            empty,
            move || riff_gui_bridge::menus::shuffle_batch(model, valid_ids(&shuffle_detail)),
        ))
        .child(icon_action(
            palette,
            "playlist-rename",
            tr(LibraryKey::RenamePlaylist),
            Icon::Pencil,
            move || {
                state.playlist_renaming.set(true);
                state.playlist_draft.set(rename_name.clone());
                state.playlist_delete_confirm.set(false);
                state.playlist_error.set(None);
            },
        ))
        .child(icon_action(
            palette,
            "playlist-delete",
            tr(LibraryKey::DeletePlaylist),
            Icon::Trash,
            move || {
                state.playlist_delete_confirm.set(true);
                state.playlist_renaming.set(false);
            },
        ))
        .into_element()
}

/// A header verb in the dense recipe, dimmed and inert when the playlist has
/// nothing to play: the empty list's Play and Shuffle say so instead of
/// starting a batch with no tracks.
fn header_action(
    palette: Signal<riff_gui_theme::Palette>,
    id: &'static str,
    label: impl Into<String>,
    text_label: impl Into<String>,
    disabled: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let label: String = label.into();
    let text_label: String = text_label.into();
    tab_ring(
        view()
            .on_press(on_press)
            .test_id(id)
            .label(label)
            .disabled(disabled)
            .flex_row()
            .items_center()
            .justify_center()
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

fn icon_action(
    palette: Signal<riff_gui_theme::Palette>,
    id: &'static str,
    label: impl Into<String>,
    glyph: Icon,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let label: String = label.into();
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

/// The rename band: a prefilled name field and Save/Cancel, with the store's
/// or the built-in rule's refusal under it.
fn rename_band(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    if !state.playlist_renaming.get() {
        return view().into_element();
    }
    let draft = state.playlist_draft;
    let write = draft;
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .px(px(tokens::SPACE_LG))
        .pb(px(tokens::SPACE_MD))
        .test_id("playlist-rename-band")
        .child(tab_ring(
            input()
                .value(draft)
                .on_change(move |text: &str| write.set(text.to_owned()))
                // The pencil opens this band to be typed in: the field takes
                // the focus as it appears, so the name can be edited at once.
                .auto_focus(true)
                .placeholder(tr(ShellKey::SidebarPlaylistName))
                .test_id("playlist-rename-input")
                .label(tr(ShellKey::SidebarPlaylistName))
                .role_body()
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
                .child(button::text(
                    palette,
                    "playlist-rename-save",
                    tr(LibraryKey::SaveName),
                    tr(LibraryKey::Save),
                    Weight::Secondary,
                    Density::Dense,
                    move || rename(model, state),
                ))
                .child(button::text(
                    palette,
                    "playlist-rename-cancel",
                    tr(ShellKey::SidebarCancel),
                    tr(ShellKey::SidebarCancel),
                    Weight::Secondary,
                    Density::Dense,
                    move || {
                        state.playlist_renaming.set(false);
                        state.playlist_draft.set(String::new());
                        state.playlist_error.set(None);
                    },
                )),
        )
        .child(error_line(state))
        .into_element()
}

/// The delete confirmation: nothing destructive until Confirm.
fn delete_band(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    if !state.playlist_delete_confirm.get() {
        return view().into_element();
    }
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .px(px(tokens::SPACE_LG))
        .pb(px(tokens::SPACE_MD))
        .test_id("playlist-delete-band")
        .child(
            text(tr(LibraryKey::DeletePlaylistConfirm))
                .flex_1()
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
        .child(button::text(
            palette,
            "playlist-delete-confirm",
            tr(LibraryKey::DeletePlaylist),
            tr(ShellKey::SidebarMenuDelete),
            Weight::Secondary,
            Density::Dense,
            move || delete(model, state),
        ))
        .child(button::text(
            palette,
            "playlist-delete-cancel",
            tr(LibraryKey::KeepPlaylist),
            tr(ShellKey::SidebarCancel),
            Weight::Secondary,
            Density::Dense,
            move || state.playlist_delete_confirm.set(false),
        ))
        .into_element()
}

/// The rows: the detail's entries over a virtual list.
fn body(model: Stored<UiModel>, state: UiState, focus: Focus, list: ElementRef) -> AnyElement {
    let palette = state.palette;
    let Some(detail) = state.playlist_detail.get() else {
        return view()
            .flex_1()
            .p(px(tokens::SPACE_LG))
            .child(empty_state::state(
                palette,
                tr(LibraryKey::PlaylistNotFound),
                || tr(LibraryKey::PlaylistNotFoundHint),
            ))
            .into_element();
    };
    if detail.rows.is_empty() {
        return view()
            .flex_1()
            .p(px(tokens::SPACE_LG))
            .child(empty_state::state_with_action(
                palette,
                tr(LibraryKey::PlaylistEmptyTitle),
                || tr(LibraryKey::PlaylistEmptyHint),
                move || {
                    crate::screens::settings::primary_row(
                        state,
                        "playlist-browse-all",
                        LibraryKey::BrowseAllTracks,
                        move || {
                            sidebar::apply(
                                model,
                                SidebarTarget::Section(LibrarySection::AllTracks),
                            );
                        },
                    )
                    .into_element()
                },
            ))
            .into_element();
    }
    let drag_from = signal(None::<usize>);
    let playlist = detail.id.clone();
    view()
        .flex_1()
        .flex_col()
        .p(px(tokens::SPACE_LG))
        .child(
            nsh_core::element::list(
                move || {
                    state
                        .playlist_detail
                        .get()
                        .map_or(0, |detail| detail.rows.len())
                },
                move |at| {
                    let rows = state.playlist_detail;
                    let playlist = playlist.clone();
                    let facts = move || {
                        rows.get()
                            .and_then(|detail| detail.rows.get(at.index()).cloned())
                    };
                    row(model, state, facts, playlist, drag_from, at.index(), focus)
                },
            )
            .estimated_item_size(px(tokens::ROW_H))
            .flex_1()
            .element_ref(&list)
            .test_id("playlist-list"),
        )
        .into_element()
}

#[allow(clippy::too_many_arguments)]
fn row(
    model: Stored<UiModel>,
    state: UiState,
    facts: impl Fn() -> Option<PlaylistRowView> + Clone + 'static,
    playlist: PlaylistId,
    drag_from: Signal<Option<usize>>,
    index: usize,
    focus: Focus,
) -> impl IntoElement {
    let palette = state.palette;
    let row_facts = facts.clone();
    let missing = move || row_facts().is_some_and(|row| row.track.is_none());
    let start = drag_from;
    let end = drag_from;
    let end_playlist = playlist.clone();
    let missing_facts = facts.clone();
    let resolved_facts = facts;
    let end_len = move || {
        state
            .playlist_detail
            .get()
            .map_or(0, |detail| detail.rows.len())
    };
    let missing_playlist = playlist.clone();
    view()
        .on_pan_start(move |_: &PanEvent| start.set(Some(index)))
        .on_pan_end(move |event: &PanEvent| {
            let Some(from) = end.get() else { return };
            end.set(None);
            #[allow(clippy::cast_possible_truncation)]
            let delta = (event.translation.y.0 / tokens::ROW_H).round() as isize;
            let len = end_len();
            if len == 0 {
                return;
            }
            let last = isize::try_from(len).unwrap_or(isize::MAX) - 1;
            let to = (isize::try_from(from).unwrap_or(0) + delta).clamp(0, last);
            let Ok(to) = usize::try_from(to) else { return };
            if to != from {
                reorder(model, end_playlist.clone(), from, to);
            }
        })
        .child(
            when(missing, move || {
                missing_row(
                    model,
                    palette,
                    missing_facts.clone(),
                    missing_playlist.clone(),
                    index,
                    focus,
                )
                .into_element()
            })
            .otherwise(move || {
                resolved_row(
                    model,
                    state,
                    resolved_facts.clone(),
                    playlist.clone(),
                    index,
                    focus,
                )
                .into_element()
            }),
        )
}

#[allow(clippy::too_many_arguments)]
fn resolved_row(
    model: Stored<UiModel>,
    state: UiState,
    facts: impl Fn() -> Option<PlaylistRowView> + Clone + 'static,
    playlist: PlaylistId,
    index: usize,
    focus: Focus,
) -> impl IntoElement {
    let view_facts = move || {
        facts().map_or_else(
            || TrackRowView::missing(TrackId(String::new())),
            |row| {
                let track = row.track;
                track.map_or_else(
                    || TrackRowView::missing(row.id),
                    |track| track_row_of(model, &track, index),
                )
            },
        )
    };
    row_of(
        model,
        state,
        // A playlist is its order: the row's place in the list leads it, and
        // the art and the artist say what the entry is.
        RowMode::Playlist,
        view_facts,
        focus.row_focus(0),
        Some(playlist),
    )
}

/// A dangling entry: its place in the list, its file name struck through,
/// and the `(missing)` marker. The full path stays in the row's tooltip. The
/// number is the list's own — a broken entry still holds its place, and the
/// column stays in sequence for the rows around it. No press action: there
/// is nothing to play or select. The row still owns a remove control and the
/// menu its place holds, so the mouse can drop it like the keyboard can.
fn missing_row(
    model: Stored<UiModel>,
    palette: Signal<riff_gui_theme::Palette>,
    facts: impl Fn() -> Option<PlaylistRowView> + Clone + 'static,
    playlist: PlaylistId,
    index: usize,
    focus: Focus,
) -> impl IntoElement {
    let menu_facts = facts.clone();
    let menu_playlist = playlist.clone();
    let remove_facts = facts.clone();
    let label_facts = facts.clone();
    let tip_facts = facts;
    let row = view()
        .h(px(tokens::ROW_H))
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .px(px(tokens::SPACE_SM))
        .rounded(px(tokens::RADIUS_SM))
        .test_id("playlist-missing")
        .on_context_menu(move |event: &ContextMenuEvent| {
            let Some(entry) = menu_facts() else {
                return;
            };
            let subject = TrackMenuSubject {
                id: entry.id,
                favorite: false,
                resolved: false,
                playlist: Some(menu_playlist.clone()),
                entry_position: Some(index),
            };
            drop(popup_menu_at(
                track::track_menu_items(model, &subject),
                event.page_position,
            ));
        })
        // There is no heart to press here; its cell keeps the number under
        // the numbers above and below.
        .child(view().w(px(tokens::FAVORITE_COL_W)))
        .child(sequence_cell(palette, move || {
            index.saturating_add(1).to_string()
        }))
        // Resolved rows carry their art in a cover-sized cell between the
        // number and the title; the dangling row reserves the same slot, so
        // its file name starts where every other row's title does.
        .child(view().w(px(tokens::ROW_COVER)))
        .child(
            text(move || label_facts().map_or_else(String::new, |row| entry_name(&row.id.0)))
                .flex_1()
                .role_body()
                .truncate()
                .line_through()
                .text_color(move || palette.get().ink_3)
                .test_id("playlist-missing-name")
                .tooltip(
                    dynamic(move || {
                        let path = tip_facts().map_or_else(String::new, |row| row.id.0);
                        path_bubble(palette, path).into_element()
                    })
                    .into_element(),
                ),
        )
        .child(
            text(tr(
                riff_backend::domain::messages::ComponentsKey::TrackMissingMarker,
            ))
            .role_label()
            .text_color(move || palette.get().ink_3),
        )
        .child(tab_ring(
            view()
                .on_press(move || {
                    if let Some(entry) = remove_facts() {
                        track::remove_from_playlist(model, playlist.clone(), entry.id);
                    }
                })
                .test_id("playlist-missing-remove")
                .label(tr(LibraryKey::RemoveFromPlaylist))
                .p(px(tokens::SPACE_XS))
                .rounded(px(tokens::RADIUS_FULL))
                .hover_wash()
                .hover(|s| s.bg(move || palette.get().row_hover))
                .child(icon(Icon::Trash, tokens::ICON_INLINE, move || {
                    palette.get().ink_3
                })),
            palette,
        ))
        // A dangling entry has nothing to play or select, but it still holds
        // a place the keyboard can reorder and remove; the cursor and the
        // Tab ring both land on it like any other row. It carries no press,
        // so its stop does nothing on activation.
        .focusable(true);
    let focused = move || {
        focus.is(Slot::Stage {
            column: 0,
            row: index,
        })
    };
    riff_gui_theme::ring::ring_when(tab_ring(row, palette), focused, palette)
}

/// A dangling entry's label: the file's own name, never the whole path.
fn entry_name(id: &str) -> String {
    Path::new(id)
        .file_name()
        .map_or_else(|| id.to_owned(), |name| name.to_string_lossy().into_owned())
}

/// The bubble a dangling row raises: the full path the label could not hold.
fn path_bubble(palette: Signal<riff_gui_theme::Palette>, path: String) -> impl IntoElement {
    text(path)
        .role_label()
        .text_color(move || palette.get().ink_2)
        .max_w(px(tokens::TOOLTIP_MAX_W))
        .p(px(tokens::SPACE_SM))
        .rounded(px(tokens::RADIUS_SM))
        .bg(move || palette.get().surface_2)
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().line)
}

pub(crate) fn error_line(state: UiState) -> AnyElement {
    let Some(reason) = state.playlist_error.get() else {
        return view().into_element();
    };
    let palette = state.palette;
    text(move || reason.clone())
        .role_label()
        .text_color(move || palette.get().error)
        .test_id("playlist-error")
        .into_element()
}

/// Rename: trim, the built-in rule, then the store's own decision.
fn rename(model: Stored<UiModel>, state: UiState) {
    let Some(detail) = state.playlist_detail.get() else {
        return;
    };
    let name =
        match riff_gui_model::judged_name(&state.playlist_draft.get(), ModelKey::EnterPlaylistName)
        {
            Ok(name) => name,
            Err(reason) => {
                state.playlist_error.set(Some(reason.render()));
                return;
            }
        };
    match model.with(|m| m.rt.playlists.rename_playlist(&detail.id, &name)) {
        Ok(true) => {
            state.playlist_renaming.set(false);
            state.playlist_draft.set(String::new());
            state.playlist_error.set(None);
        }
        Ok(false) => state
            .playlist_error
            .set(Some(tr(LibraryKey::PlaylistNoLongerExists))),
        Err(e) => state.playlist_error.set(Some(error_text(&e.to_detail()))),
    }
}

/// Delete after confirmation: the row and its entries go in one transaction;
/// the stage returns to the Library, its slots cleared.
fn delete(model: Stored<UiModel>, state: UiState) {
    let Some(detail) = state.playlist_detail.get() else {
        return;
    };
    let deleted = detail.id.clone();
    match model.with(|m| m.rt.playlists.delete_playlist(&detail.id)) {
        Ok(_) => {
            // The Playlists tab falls back to its first remaining playlist,
            // or to its `No playlists yet` empty stage when the last one
            // went. The sidebar may still carry the deleted row until the
            // next pump tick, so it is filtered out here.
            let next = state
                .sidebar
                .get_untracked()
                .playlists
                .iter()
                .find(|row| row.id != deleted)
                .map(|row| row.id.clone());
            state.playlist_detail.set(None);
            state.playlist_delete_confirm.set(false);
            state.playlist_error.set(None);
            riff_gui_shell::tool_tabs::select_playlist(model, state, next);
        }
        Err(e) => state.playlist_error.set(Some(error_text(&e.to_detail()))),
    }
}

/// Commit one drag: the current entry order with `from` moved to `to`, one
/// `reorder_playlist_entries` transaction. The order is read fresh from the
/// seam so a detail signal one tick behind never reorders stale ids.
pub fn reorder(model: Stored<UiModel>, playlist: PlaylistId, from: usize, to: usize) {
    let ids = model.with(|m| {
        m.rt.session_views.playlist_view(&playlist).map(|view| {
            view.rows
                .iter()
                .map(|(id, _, _)| id.clone())
                .collect::<Vec<TrackId>>()
        })
    });
    let Some(mut ids) = ids else { return };
    if from >= ids.len() || to >= ids.len() {
        return;
    }
    let moved = ids.remove(from);
    ids.insert(to, moved);
    let state = model.with(|m| m.signals());
    let outcome = model.with(|m| m.rt.playlists.reorder_playlist_entries(&playlist, &ids));
    if let Err(e) = outcome {
        tracing::warn!("Failed to reorder the playlist: {e}");
        riff_gui_bridge::toasts::push(
            state,
            NoticeSeverity::Error,
            tr(MenusKey::ToastPlaylistTitle),
            error_text(&DetailMessage::new(LibraryKey::ReorderFailed, e.detail())),
        );
    }
}

/// One playlist entry's keyboard verbs. The row is resolved through the same
/// detail the stage renders, so the entry the cursor names is the entry the
/// verb acts on. A dangling entry has no playback verb, but keeps its place
/// for the reorder and removal ones.
pub(crate) fn entry_verb(
    model: Stored<UiModel>,
    state: UiState,
    focus: Signal<Option<Slot>>,
    playlist: &PlaylistId,
    row: usize,
    verb: RowVerb,
) {
    let Some(detail) = state.playlist_detail.get_untracked() else {
        return;
    };
    let Some(entry) = detail.rows.get(row).cloned() else {
        return;
    };
    let track_id = entry.track.as_ref().map(|track| track.id.clone());
    match verb {
        RowVerb::Activate => {
            // The resolved row's press selects; a dangling row has no press.
            if entry.track.is_some() {
                select_track(model, entry.id.clone());
            }
        }
        RowVerb::Play => {
            if let Some(id) = track_id {
                track::play(model, id);
            }
        }
        RowVerb::PlayNext => {
            if let Some(id) = track_id {
                track::play_next(model, id);
            }
        }
        RowVerb::AddToQueue => {
            if let Some(id) = track_id {
                track::add_to_queue(model, id);
            }
        }
        RowVerb::Favorite => {
            if let Some(track) = entry.track.as_ref() {
                track::set_favorite(model, track.id.clone(), !track.favorite);
            }
        }
        RowVerb::Menu => {
            // The row press selects first; a dangling entry cannot be
            // selected (there is no Track), but its menu still offers the
            // reorder and removal items its place holds.
            if entry.track.is_some() {
                select_track(model, entry.id.clone());
            }
            let subject = TrackMenuSubject {
                id: entry.id,
                favorite: entry.track.as_ref().is_some_and(|track| track.favorite),
                resolved: entry.track.is_some(),
                playlist: Some(playlist.clone()),
                entry_position: Some(row),
            };
            drop(nsh_core::element::desktop::popup_menu(
                track::track_menu_items(model, &subject),
            ));
        }
        RowVerb::ReorderUp | RowVerb::ReorderDown => {
            let len = detail.rows.len();
            let to = match verb {
                RowVerb::ReorderUp => row.checked_sub(1),
                RowVerb::ReorderDown => (row + 1 < len).then_some(row + 1),
                _ => None,
            };
            let Some(to) = to else { return };
            reorder(model, playlist.clone(), row, to);
            // The cursor stays on the entry that moved: its new index.
            focus.set(Some(Slot::Stage { column: 0, row: to }));
        }
        RowVerb::Remove => {
            track::remove_from_playlist(model, playlist.clone(), entry.id);
            let new_len = detail.rows.len().saturating_sub(1);
            // The neighbour that falls into the removed row's place, or no
            // row at all when the list emptied.
            focus.set((new_len > 0).then_some(Slot::Stage {
                column: 0,
                row: row.min(new_len - 1),
            }));
        }
    }
}

/// One playlist's valid ids, in order — the header's Play/Shuffle batch.
#[must_use]
pub fn valid_ids(detail: &PlaylistDetail) -> Vec<TrackId> {
    detail
        .rows
        .iter()
        .filter(|row| row.valid)
        .map(|row| row.id.clone())
        .collect()
}
