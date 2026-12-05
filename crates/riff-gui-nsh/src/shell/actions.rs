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

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::menus::track::{self, TrackMenuSubject};
use crate::model::StageKind;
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
        ChromeSlot::Play => primary(model),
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
        ChromeSlot::Settings => crate::screens::settings::open(model, state),
    }
}

/// The primary button's three-state body: pause while playing, resume while
/// paused, and a fresh random session while stopped. Read under the playback
/// lock, exactly as the button's press did.
fn primary(model: Stored<UiModel>) {
    model.with(|m| {
        let session = m.rt.playback.lock_or_recover();
        match session.playback_state {
            PlaybackState::Playing => m.rt.ui_transport.pause(),
            PlaybackState::Paused => m.rt.ui_transport.resume(),
            PlaybackState::Stopped => m.rt.ui_transport.play_random(),
        }
    });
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
/// [`row`] — playlists reorder and remove, queue rows promote and remove —
/// so the vocabulary is one enum from the start.
#[allow(dead_code)] // the later surfaces' arms land with their tickets
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RowVerb {
    /// Enter or Space: the row's press.
    Activate,
    Play,
    PlayNext,
    AddToQueue,
    /// Shift+F10: select the row, then open its context menu.
    Menu,
    ReorderUp,
    ReorderDown,
    Remove,
}

/// Activate the traversal-focused stage row. The flat and album listings
/// resolve the row through the same read their Enter selection takes, so the
/// verbs and the selection can never name different rows. The opened lists
/// own their own lookups and verbs, one arm each.
pub(crate) fn row(
    model: Stored<UiModel>,
    state: UiState,
    focus: Signal<Option<Slot>>,
    verb: RowVerb,
) {
    let Some(Slot::Stage { column: 0, row }) = focus.get_untracked() else {
        return;
    };
    match state.nav.get_untracked().open {
        Some(crate::model::OpenedList::Playlist(id)) => {
            crate::screens::playlists::entry_verb(model, state, focus, &id, row, verb);
            return;
        }
        Some(crate::model::OpenedList::SmartList(_)) => {
            crate::screens::smart_playlists::builtin_entry_verb(model, state, row, verb);
            return;
        }
        Some(crate::model::OpenedList::CustomList(id)) => {
            crate::screens::smart_playlists::custom_entry_verb(model, state, &id, row, verb);
            return;
        }
        None => {}
    }
    let kind = match crate::model::stage_of(&state.nav.get_untracked()) {
        Some(StageKind::Flat) => Listing::Flat,
        Some(StageKind::Tracks { .. }) => Listing::Album,
        _ => return,
    };
    let Some(track) = model.with(|m| list::track_at(m, row, kind)) else {
        return;
    };
    match verb {
        RowVerb::Activate => {
            crate::components::track_row::select_track(model, track.id.clone());
        }
        RowVerb::Play => track::play(model, track.id.clone()),
        RowVerb::PlayNext => track::play_next(model, track.id.clone()),
        RowVerb::AddToQueue => track::add_to_queue(model, track.id.clone()),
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
