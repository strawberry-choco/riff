//! One action per control: the pointer press and the keyboard activation
//! call the same function, so Enter or Space on a focused chrome slot
//! performs exactly what its press does.
//!
//! The chrome's actions read the playback session the way each control's
//! own press did: the transport intents go through `rt.ui_transport`, the
//! session toggles take the playback lock, and the view and overlay switches
//! go through the composition's seam. Search is the one slot with no press of
//! its own — its "press" is the field's platform focus, so the slot asks the
//! field for it.
//!
//! [`track_verb`] is the one verb map every track row shares: the row
//! dispatch in the composition's seam and the View surfaces' own presses both
//! call it, so a keyboard verb and a press cannot drift apart.

use nsh_core::element::desktop::popup_menu;
use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::PlaybackState;
use riff_backend::domain::{Track, TrackId};

use riff_gui_bridge::UiModel;
use riff_gui_bridge::intent;
use riff_gui_bridge::menus::track::{self, TrackMenuSubject};
use riff_gui_bridge::state::UiState;
use riff_gui_model::PlaybackView;
use riff_gui_model::intent::TrackMenuIntent;

use super::{ChromeSlot, Surfaces};

/// Activate one chrome control. The pointer presses in the title bar and the
/// player bar call this same function, so a press and Enter/Space cannot
/// drift apart.
pub(crate) fn chrome(
    model: Stored<UiModel>,
    state: UiState,
    slot: ChromeSlot,
    search: ElementRef,
    surfaces: &'static dyn Surfaces,
) {
    match slot {
        ChromeSlot::Search => search.focus(),
        ChromeSlot::Info | ChromeSlot::Expand => surfaces.toggle_now_playing(model, state),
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
        ChromeSlot::Queue => riff_gui_bridge::runtime::toggle_queue_open(model, state),
        ChromeSlot::Mute => model.with(|m| {
            m.rt.ui_transport
                .toggle_mute(&mut m.rt.playback.lock_or_recover());
        }),
        ChromeSlot::Shortcuts => super::sheet::open(state),
        ChromeSlot::Toast => riff_gui_bridge::toasts::dismiss_newest(state),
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

pub(crate) use riff_gui_model::intent::RowVerb;

/// One focused track's verbs — the one dispatch every track row shares, the
/// folder tree, the flat and album listings and the smart-list rows alike.
pub(crate) fn track_verb(model: Stored<UiModel>, track: &Track, verb: RowVerb) {
    let state = model.with(|m| m.signals());
    match verb {
        RowVerb::Activate => {
            riff_gui_bridge::rows::select_track(model, track.id.clone());
        }
        RowVerb::Play => intent::apply(model, state, &TrackMenuIntent::Play(track.id.clone())),
        RowVerb::PlayNext => {
            intent::apply(model, state, &TrackMenuIntent::PlayNext(track.id.clone()));
        }
        RowVerb::AddToQueue => {
            intent::apply(model, state, &TrackMenuIntent::AddToQueue(track.id.clone()));
        }
        RowVerb::Favorite => {
            intent::apply(
                model,
                state,
                &TrackMenuIntent::SetFavorite {
                    track: track.id.clone(),
                    favorite: !track.favorite,
                },
            );
        }
        RowVerb::Menu => {
            // The menu's press selects first; the keyboard verb mirrors that
            // order so the menu's own items act on the row it names.
            riff_gui_bridge::rows::select_track(model, track.id.clone());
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
