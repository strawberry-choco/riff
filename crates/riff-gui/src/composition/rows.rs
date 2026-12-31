//! The row activation dispatch: one verb map over the stage families and the
//! queue segment, moved out of the shell by ticket 09 so the shell names no
//! View surface.
//!
//! Every listing resolves the row through the same read its pointer press
//! takes — the flat and album listings through the row window, the folder
//! tree through the cached flattened targets, a browse entity row through
//! its own press, the opened lists through their own lookups — so the verbs
//! and the selection can never name different rows. A browse entity row
//! mirrors its press — the selection write that drills the next column and
//! asks the cursor to follow it — while the Tracks column keeps the track
//! verbs. The opened lists own their own verbs, one arm each.

use nsh_core::element::desktop::popup_menu;
use nsh_core::prelude::*;

use riff_gui_bridge::UiModel;
use riff_gui_bridge::intent;
use riff_gui_bridge::menus::track;
use riff_gui_bridge::state::{FolderTarget, UiState};
use riff_gui_model::intent::{QueueRowIntent, RowVerb, TrackMenuIntent};
use riff_gui_model::{LeftTab, StageKind};
use riff_gui_screens::library::list::{self, Listing};
use riff_gui_shell::{Slot, actions::track_verb};

/// Activate the traversal-focused stage row.
#[allow(
    clippy::too_many_lines,
    reason = "one dispatch over the stage families; the arms are the verb map"
)]
pub(crate) fn row(
    model: Stored<UiModel>,
    state: UiState,
    focus: Signal<Option<Slot>>,
    verb: RowVerb,
) {
    // The queue is its own segment: row 0 is the pinned current track and
    // refuses every row verb; row `n > 0` is upcoming window position
    // `n - 1`, the same position the row's own press passes. No stage lookup
    // applies, so this arm returns.
    if let Some(Slot::Queue(row)) = focus.get_untracked() {
        queue_verb(model, state, focus, row, verb);
        return;
    }
    let Some(Slot::Stage { column, row }) = focus.get_untracked() else {
        return;
    };
    // The Duplicates stage owns its own single Tracks column: the standard
    // track verbs run on the selected group's row.
    if riff_gui_bridge::duplicates::stage_active(&state) {
        riff_gui_screens::duplicate_tracks::row_verb(model, state, row, verb);
        return;
    }
    // The Flagged Tracks stage owns its own single Tracks column: its rows
    // resolve through the flagged projection and keep the standard track
    // verbs.
    if state.left_tab.get_untracked() == LeftTab::Flagged {
        if let Some(track) = model.with(|m| m.rt.session_views.flagged_window(row)) {
            track_verb(model, &track.track, verb);
        }
        return;
    }
    let nav = state.nav.get_untracked();
    // The opened lists are single-column stages: a focused entry resolves
    // through the list's own read and takes its own verbs, one arm each.
    if column == 0 {
        match nav.open.as_ref() {
            Some(riff_gui_model::OpenedList::Playlist(id)) => {
                riff_gui_screens::playlists::entry_verb(model, state, focus, id, row, verb);
                return;
            }
            Some(riff_gui_model::OpenedList::SmartList(_)) => {
                riff_gui_screens::smart_playlists::builtin_entry_verb(model, state, row, verb);
                return;
            }
            Some(riff_gui_model::OpenedList::CustomList(id)) => {
                riff_gui_screens::smart_playlists::custom_entry_verb(model, state, id, row, verb);
                return;
            }
            None => {}
        }
    }
    // The folder tree is its own single-column stage: a folder row's press
    // toggles the expansion and selects the folder, a track row keeps the
    // track verbs.
    if riff_gui_model::stage_of(&nav) == Some(StageKind::Folders) {
        let targets = state.folder_targets.get_untracked();
        match targets.get(row) {
            // Enter and Space on a folder row are the row's press:
            // toggle the expansion and select the folder.
            Some(FolderTarget::Folder { path, .. }) => {
                if verb == RowVerb::Activate {
                    riff_gui_screens::library::folders::toggle_folder(model, path.clone());
                }
            }
            Some(FolderTarget::Track { track, .. }) => {
                track_verb(model, track.as_ref(), verb);
            }
            None => {}
        }
        return;
    }
    if riff_gui_model::stage_of(&nav).is_none() {
        return;
    }
    let plan =
        riff_gui_model::stage_plan_parts(nav.browse_mode, nav.library_section, &nav.browser_path);
    let Some(kind) = plan.get(column) else {
        return;
    };
    if kind.is_entity_listing() {
        if verb != RowVerb::Activate || !state.stage_loaded(kind) {
            return;
        }
        let Some(entity) = riff_gui_screens::library::browse::stage_rows(state.columns, kind)
            .get(row)
            .cloned()
        else {
            return;
        };
        let Some((level, selection)) =
            riff_gui_screens::library::browse::selection_at(kind, &entity.key)
        else {
            return;
        };
        riff_gui_screens::library::browse::select_entity(model, level, selection);
        // The drill's nav write is a stage switch: name the column it opened
        // in the one-shot request so the cursor follows it instead of
        // clearing. The next normalize pass clamps it if the column is empty.
        let target = riff_gui_bridge::state::FocusRequest::Stage {
            column: column + 1,
            row: 0,
        };
        let after = state.nav.get_untracked();
        if column + 1
            < riff_gui_model::stage_plan_parts(
                after.browse_mode,
                after.library_section,
                &after.browser_path,
            )
            .len()
        {
            if after == nav {
                // The row was already the path's selection, so no nav write
                // will run the normalize effect; move the cursor here.
                focus.set(Some(riff_gui_shell::slot_of_request(target)));
            } else {
                state.focus_request.set(Some(target));
            }
        }
        return;
    }
    let listing = match kind {
        StageKind::Flat => Listing::Flat,
        StageKind::Tracks { .. } => Listing::Album,
        _ => return,
    };
    let Some(track) = model.with(|m| list::track_at(m, row, listing)) else {
        return;
    };
    track_verb(model, track.as_ref(), verb);
}

/// One focused queue row's verbs. The segment has no phantom pinned row: the
/// current row exists only while something plays, so with no current track
/// row `n` addresses upcoming window position `n`, and with one it addresses
/// `n - 1` after the pinned row 0 (which takes no play, promote, remove or
/// menu, but can be favorited). Enter and Space play the focused upcoming
/// track now; Shift+Enter promotes it; Delete removes it; Shift+F10 selects
/// the row and opens the same menu its context press opens. A removal
/// shortens the segment by at most one, so the cursor clamps at once.
fn queue_verb(
    model: Stored<UiModel>,
    state: UiState,
    focus: Signal<Option<Slot>>,
    row: usize,
    verb: RowVerb,
) {
    let playback = state.playback.get_untracked();
    let pinned = usize::from(playback.current.is_some());
    if pinned > 0 && row == 0 {
        // The pinned current row takes no play, promote, remove or menu;
        // its track can still be favorited from here.
        if verb == RowVerb::Favorite
            && let Some(current) = playback.current.as_ref()
        {
            intent::apply(
                model,
                state,
                &TrackMenuIntent::SetFavorite {
                    track: current.id.clone(),
                    favorite: !current.favorite,
                },
            );
        }
        return;
    }
    let position = row.saturating_sub(pinned);
    match verb {
        RowVerb::Activate | RowVerb::Play => {
            if let Some(id) = playback.up_next.get(position).map(|track| track.id.clone()) {
                intent::apply(model, state, &TrackMenuIntent::Play(id));
            }
        }
        RowVerb::PlayNext => {
            intent::apply_queue(model, state, &QueueRowIntent::Promote(position));
        }
        RowVerb::Menu => {
            focus.set(Some(Slot::Queue(row)));
            drop(popup_menu(track::queue_menu_items(model, position)));
        }
        RowVerb::Favorite => {
            if let Some(track) = playback.up_next.get(position) {
                intent::apply(
                    model,
                    state,
                    &TrackMenuIntent::SetFavorite {
                        track: track.id.clone(),
                        favorite: !track.favorite,
                    },
                );
            }
        }
        RowVerb::Remove => {
            intent::apply_queue(model, state, &QueueRowIntent::Remove(position));
            let upcoming = state.playback.get_untracked().up_next.len();
            let rows = pinned + upcoming;
            focus.set((rows > 0).then(|| Slot::Queue(row.min(rows - 1))));
        }
        RowVerb::AddToQueue | RowVerb::ReorderUp | RowVerb::ReorderDown => {}
    }
}
