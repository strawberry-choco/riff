//! One action per control: the pointer press and the keyboard activation
//! call the same function, so Enter or Space on a focused chrome slot
//! performs exactly what its press does.
//!
//! The chrome's actions read the playback session the way each control's
//! own press did: the transport intents go through `rt.ui_transport`, the
//! session toggles take the playback lock, and the view and overlay switches
//! call the screen functions their presses call. Search is the one slot with
//! no press of its own — its "press" is the field's platform focus, so the
//! slot asks the field for it.
//!
//! [`row`] is the same seam for a traversal-focused stage row. This ticket
//! owns the flat and album track listings; the playlist, browse, folder and
//! queue arms are added by their tickets, one match arm each.

use nsh_core::element::desktop::popup_menu;
use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::{PlaybackState, ViewMode};
use riff_backend::domain::{Track, TrackId};

use crate::bridge::UiModel;
use crate::bridge::state::{FolderTarget, UiState};
use crate::menus::track::{self, TrackMenuSubject};
use crate::model::{PlaybackView, StageKind};
use crate::screens::library::list::{self, Listing};

use super::{ChromeSlot, Slot};

/// Activate one chrome control. The pointer presses in the title bar and the
/// player bar call this same function, so a press and Enter/Space cannot
/// drift apart.
pub(crate) fn chrome(model: Stored<UiModel>, state: UiState, slot: ChromeSlot, search: ElementRef) {
    match slot {
        ChromeSlot::Search => search.focus(),
        ChromeSlot::Info | ChromeSlot::Expand => toggle_now_playing(model, state),
        ChromeSlot::Previous => model.with(|m| m.rt.ui_transport.previous()),
        ChromeSlot::Play => primary(model, state),
        ChromeSlot::Next => model.with(|m| m.rt.ui_transport.next()),
        ChromeSlot::Stop => model.with(|m| m.rt.ui_transport.stop()),
        ChromeSlot::Shuffle => model.with(|m| {
            m.rt.ui_transport
                .toggle_shuffle(&mut m.rt.playback.lock_or_recover());
        }),
        ChromeSlot::Repeat => model.with(|m| {
            m.rt.ui_transport
                .toggle_repeat(&mut m.rt.playback.lock_or_recover());
        }),
        ChromeSlot::Queue => crate::bridge::runtime::toggle_queue_open(model, state),
        ChromeSlot::Mute => model.with(|m| {
            m.rt.ui_transport
                .toggle_mute(&mut m.rt.playback.lock_or_recover());
        }),
        ChromeSlot::Shortcuts => super::sheet::open(state),
        ChromeSlot::Toast => crate::bridge::toasts::dismiss_newest(state),
    }
}

/// What the primary control does. The one classification both consumers
/// read: the press below dispatches it, and the player bar's face maps it to
/// its glyph and label.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum PrimaryIntent {
    /// Pause while the session plays.
    Pause,
    /// Resume while the session is paused.
    Resume,
    /// Play the parked queue's current track, or its first upcoming track
    /// when the current one no longer resolves.
    Play(TrackId),
    /// Start a fresh random session: only a stopped session with no queue.
    PlayRandom,
}

/// Classify the primary control's action from the playback view. The
/// stopped branch resolves the track id once, here, so the face's "queue
/// is non-empty" test is a consequence of which intent it receives rather
/// than a second predicate over the same view.
pub(crate) fn primary_intent(view: &PlaybackView) -> PrimaryIntent {
    match view.state {
        PlaybackState::Playing => PrimaryIntent::Pause,
        PlaybackState::Paused => PrimaryIntent::Resume,
        PlaybackState::Stopped => match view.current.as_deref().or_else(|| view.up_next.first()) {
            Some(track) => PrimaryIntent::Play(track.id.clone()),
            None => PrimaryIntent::PlayRandom,
        },
    }
}

/// The primary button's press: dispatch the intent. Pause while playing,
/// resume while paused, and while stopped play the parked queue's current
/// track (or its first upcoming track when the current one no longer
/// resolves). Only a session with no queue starts a fresh random one.
fn primary(model: Stored<UiModel>, state: UiState) {
    match primary_intent(&state.playback.get()) {
        PrimaryIntent::Pause => model.with(|m| m.rt.ui_transport.pause()),
        PrimaryIntent::Resume => model.with(|m| m.rt.ui_transport.resume()),
        PrimaryIntent::Play(id) => model.with(|m| m.rt.ui_transport.play(id)),
        PrimaryIntent::PlayRandom => model.with(|m| m.rt.ui_transport.play_random()),
    }
}

/// The now-playing zone and the expand toggle share one switch: the enlarged
/// view when it is not up, the library when it is.
fn toggle_now_playing(model: Stored<UiModel>, state: UiState) {
    if state.nav.get().view_mode == ViewMode::NowPlaying {
        crate::screens::now_playing::close(model, state);
    } else {
        crate::screens::now_playing::open(model, state);
    }
}

/// What a focused row's key asks for. Later tickets add their own arms to
/// [`row`]: playlists reorder and remove, queue rows play, promote and
/// remove. The vocabulary is one enum from the start.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RowVerb {
    /// Enter or Space: the row's press.
    Activate,
    Play,
    PlayNext,
    AddToQueue,
    /// Shift+F10: select the row, then open its context menu.
    Menu,
    /// F: toggle the focused track's favorite flag.
    Favorite,
    ReorderUp,
    ReorderDown,
    Remove,
}

/// Activate the traversal-focused stage row. Every listing resolves the row
/// through the same read its pointer press takes — the flat and album
/// listings through the row window, the folder tree through the cached
/// flattened targets, a browse entity row through its own press, the opened
/// lists through their own lookups — so the verbs and the selection can
/// never name different rows. A browse entity row mirrors its press — the
/// selection write that drills the next column and asks the cursor to follow
/// it — while the Tracks column keeps the track verbs. The opened lists own
/// their own verbs, one arm each.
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
    if crate::screens::duplicate_tracks::stage_active(&state) {
        crate::screens::duplicate_tracks::row_verb(model, state, row, verb);
        return;
    }
    let nav = state.nav.get_untracked();
    // The opened lists are single-column stages: a focused entry resolves
    // through the list's own read and takes its own verbs, one arm each.
    // The Flagged review is a shared-Track listing like them: its focused
    // row resolves through the flagged read and keeps the standard track
    // verbs through the normal track-row path — while Advanced mode holds.
    // The gate is the branch table's and the focus shape's
    // (`NavView::flagged_open`), so an open review whose Advanced mode
    // turned off is no open list here either: the browse stage's verbs
    // below serve the stage it fell back to.
    let advanced = state.settings.get_untracked().flags.advanced_mode;
    if column == 0 {
        match nav.open.as_ref() {
            Some(crate::model::OpenedList::Playlist(id)) => {
                crate::screens::playlists::entry_verb(model, state, focus, id, row, verb);
                return;
            }
            Some(crate::model::OpenedList::SmartList(_)) => {
                crate::screens::smart_playlists::builtin_entry_verb(model, state, row, verb);
                return;
            }
            Some(crate::model::OpenedList::CustomList(id)) => {
                crate::screens::smart_playlists::custom_entry_verb(model, state, id, row, verb);
                return;
            }
            Some(crate::model::OpenedList::Flagged) if nav.flagged_open(advanced) => {
                if let Some(track) = model.with(|m| m.rt.session_views.flagged_window(row)) {
                    track_verb(model, &track, verb);
                }
                return;
            }
            // An open review with Advanced mode off is no open list: the
            // browse stage's verbs below serve the stage it fell back to.
            Some(crate::model::OpenedList::Flagged) | None => {}
        }
    }
    // An open Flagged review whose Advanced mode turned off fell through
    // the match above: the Library's own stage stands. The stage helpers
    // treat any open slot as "no stage", so the fallback reads the nav with
    // the slot ignored — the stage the branch table and the focus shape
    // both fell back to (`NavView::flagged_open`).
    let settled;
    let nav = if nav
        .open
        .as_ref()
        .is_some_and(crate::model::OpenedList::is_flagged)
        && !advanced
    {
        settled = crate::model::NavView {
            open: None,
            ..nav.clone()
        };
        &settled
    } else {
        &nav
    };
    // The folder tree is its own single-column stage: a folder row's press
    // toggles the expansion and selects the folder, a track row keeps the
    // track verbs.
    if crate::model::stage_of(nav) == Some(StageKind::Folders) {
        let targets = state.folder_targets.get_untracked();
        match targets.get(row) {
            // Enter and Space on a folder row are the row's press:
            // toggle the expansion and select the folder.
            Some(FolderTarget::Folder { path, .. }) => {
                if verb == RowVerb::Activate {
                    crate::screens::library::folders::toggle_folder(model, path.clone());
                }
            }
            Some(FolderTarget::Track { track, .. }) => {
                track_verb(model, track.as_ref(), verb);
            }
            None => {}
        }
        return;
    }
    if crate::model::stage_of(nav).is_none() {
        return;
    }
    let plan =
        crate::model::stage_plan_parts(nav.browse_mode, nav.library_section, &nav.browser_path);
    let Some(kind) = plan.get(column) else {
        return;
    };
    if kind.is_entity_listing() {
        if verb != RowVerb::Activate || !state.stage_loaded(kind) {
            return;
        }
        let Some(entity) = crate::screens::library::browse::stage_rows(state.columns, kind)
            .get(row)
            .cloned()
        else {
            return;
        };
        let Some((level, selection)) =
            crate::screens::library::browse::selection_at(kind, &entity.key)
        else {
            return;
        };
        crate::screens::library::browse::select_entity(model, level, selection);
        // The drill's nav write is a stage switch: name the column it opened
        // in the one-shot request so the cursor follows it instead of
        // clearing. The next normalize pass clamps it if the column is empty.
        let target = Slot::Stage {
            column: column + 1,
            row: 0,
        };
        let after = state.nav.get_untracked();
        if column + 1
            < crate::model::stage_plan_parts(
                after.browse_mode,
                after.library_section,
                &after.browser_path,
            )
            .len()
        {
            if after == *nav {
                // The row was already the path's selection, so no nav write
                // will run the normalize effect; move the cursor here.
                focus.set(Some(target));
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
            track::set_favorite(model, current.id.clone(), !current.favorite);
        }
        return;
    }
    let position = row.saturating_sub(pinned);
    match verb {
        RowVerb::Activate | RowVerb::Play => {
            if let Some(id) = playback.up_next.get(position).map(|track| track.id.clone()) {
                track::play(model, id);
            }
        }
        RowVerb::PlayNext => track::promote_upcoming(model, position),
        RowVerb::Menu => {
            focus.set(Some(Slot::Queue(row)));
            drop(popup_menu(track::queue_menu_items(model, position)));
        }
        RowVerb::Favorite => {
            if let Some(track) = playback.up_next.get(position) {
                track::set_favorite(model, track.id.clone(), !track.favorite);
            }
        }
        RowVerb::Remove => {
            track::remove_upcoming(model, position);
            let upcoming = state.playback.get_untracked().up_next.len();
            let rows = pinned + upcoming;
            focus.set((rows > 0).then(|| Slot::Queue(row.min(rows - 1))));
        }
        RowVerb::AddToQueue | RowVerb::ReorderUp | RowVerb::ReorderDown => {}
    }
}

/// One focused track's verbs — the one dispatch every track row shares, the
/// folder tree, the flat and album listings and the smart-list rows alike.
pub(crate) fn track_verb(model: Stored<UiModel>, track: &Track, verb: RowVerb) {
    match verb {
        RowVerb::Activate => {
            crate::components::track_row::select_track(model, track.id.clone());
        }
        RowVerb::Play => track::play(model, track.id.clone()),
        RowVerb::PlayNext => track::play_next(model, track.id.clone()),
        RowVerb::AddToQueue => track::add_to_queue(model, track.id.clone()),
        RowVerb::Favorite => {
            track::set_favorite(model, track.id.clone(), !track.favorite);
        }
        RowVerb::Menu => {
            // The menu's press selects first; the keyboard verb mirrors that
            // order so the menu's own items act on the row it names.
            crate::components::track_row::select_track(model, track.id.clone());
            let subject = TrackMenuSubject {
                id: track.id.clone(),
                favorite: track.favorite,
                resolved: true,
                playlist: None,
                entry_position: None,
            };
            drop(popup_menu(track::track_menu_items(model, &subject)));
        }
        RowVerb::ReorderUp | RowVerb::ReorderDown | RowVerb::Remove => {}
    }
}
