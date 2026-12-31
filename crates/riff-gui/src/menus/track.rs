//! The track context menu, and the single-track actions it dispatches: the
//! egui components crate's track menu ported to a native popup, over one home
//! for what a track's own controls do. The item order and labels are that
//! renderer's — Play, Play Next, Add to Queue, Add to Playlist, the Favourite
//! flip, Remove from Playlist (playlist rows), Edit Tags, Measure
//! `ReplayGain`, Analyze Fidelity and Inspect Fidelity (resolved tracks) —
//! with a missing row reduced to what needs no Track.
//!
//! The dispatch is the egui host's: every playback item is one transport
//! call, the playlist items are one durable store call, and the Favourite
//! item writes through the same port method the row's heart does. The row's
//! own heart, double-press and the queue panel's rows call the same functions
//! rather than respelling them, so one track's actions have one home. The
//! queue row's own menu (Play now, Play next, Remove from queue) lives here
//! too, over the same transport calls.

use nsh_core::element::desktop::{MenuItem, popup_menu_at};
use nsh_core::prelude::*;
use riff_backend::app::events::NoticeSeverity;
use riff_backend::domain::messages::{DetailMessage, MenusKey};
use riff_backend::domain::{PlaylistId, TrackId};

use crate::bridge::UiModel;
use crate::bridge::rows::select_track;
use crate::shell::shortcuts::{ADD_TO_QUEUE, PLAY, PLAY_NEXT, QUEUE_PLAY, REMOVE, Shortcut};
use riff_gui_model::TagEditTarget;
use riff_gui_model::i18n::{error_text, tr};

use super::{add_to_playlist_items, playlist_choices};

/// Apply a shortcut row's menu keystroke when it names exactly one (a
/// gesture or a multi-key row names none).
trait MenuShortcut {
    fn menu_shortcut(self, key: Shortcut) -> Self;
}

impl MenuShortcut for MenuItem {
    fn menu_shortcut(self, key: Shortcut) -> Self {
        match key.menu_keystroke() {
            Some(keystroke) => self.shortcut(keystroke),
            None => self,
        }
    }
}

/// Where a right-click landed: the row's identity, the favourite fact its
/// label flips on, whether the row resolved a Track, and the playlist it is
/// an entry of (if any).
#[derive(Debug, Clone)]
pub struct TrackMenuSubject {
    pub id: TrackId,
    pub favorite: bool,
    /// `false` for a dangling playlist entry: no playback, no favourite, no
    /// tag, `ReplayGain` or Fidelity items.
    pub resolved: bool,
    /// `Some` only for a user playlist's row.
    pub playlist: Option<PlaylistId>,
    /// The row's place in its playlist, when it is an entry: the Move Up and
    /// Move Down items act on it. `None` everywhere else.
    pub entry_position: Option<usize>,
}

/// Open the menu at the context event's page position. Opening selects the
/// row first, exactly the egui host's order.
pub fn open_track_menu(model: Stored<UiModel>, subject: TrackMenuSubject, at: Point<Points>) {
    select_track(model, subject.id.clone());
    let items = track_menu_items(model, &subject);
    drop(popup_menu_at(items, at));
}

/// The item list, built at open time so the playlist submenu and the
/// Favourite label reflect the row's live facts.
#[must_use]
pub fn track_menu_items(model: Stored<UiModel>, subject: &TrackMenuSubject) -> Vec<MenuItem> {
    let mut items = Vec::new();
    if subject.resolved {
        let id = subject.id.clone();
        items.push(
            MenuItem::new(tr(MenusKey::ItemPlay))
                .menu_shortcut(PLAY)
                .on_select({
                    let id = id.clone();
                    move || play(model, id.clone())
                }),
        );
        items.push(
            MenuItem::new(tr(MenusKey::ItemPlayNext))
                .menu_shortcut(PLAY_NEXT)
                .on_select({
                    let id = id.clone();
                    move || play_next(model, id.clone())
                }),
        );
        items.push(
            MenuItem::new(tr(MenusKey::ItemAddToQueue))
                .menu_shortcut(ADD_TO_QUEUE)
                .on_select({
                    let id = id.clone();
                    move || add_to_queue(model, id.clone())
                }),
        );
        let choices = model.with(playlist_choices);
        items.push(MenuItem::submenu(
            tr(MenusKey::ItemAddToPlaylist),
            add_to_playlist_items(model, &choices, &id),
        ));
        items.push(MenuItem::separator());
        let favorite_label = if subject.favorite {
            tr(MenusKey::ItemRemoveFromFavorites)
        } else {
            tr(MenusKey::ItemAddToFavorites)
        };
        let favorite = !subject.favorite;
        items.push(
            MenuItem::new(favorite_label)
                .on_select(move || set_favorite(model, id.clone(), favorite)),
        );
    }
    if let Some(playlist) = subject.playlist.clone() {
        playlist_entry_items(model, playlist, subject, &mut items);
    }
    if subject.resolved {
        items.push(MenuItem::separator());
        let edit_id = subject.id.clone();
        items.push(
            MenuItem::new(tr(MenusKey::ItemEditTags)).on_select(move || {
                crate::screens::inspector::tag_editor::begin(
                    model,
                    TagEditTarget::Track(edit_id.clone()),
                );
            }),
        );
        items.push(
            MenuItem::new(tr(MenusKey::ItemMeasureReplayGain)).on_select({
                let id = subject.id.clone();
                move || measure_replaygain(model, id.clone())
            }),
        );
        items.push(MenuItem::new(tr(MenusKey::ItemAnalyzeFidelity)).on_select({
            let id = subject.id.clone();
            move || analyze_fidelity(model, id.clone())
        }));
        items.push(MenuItem::new(tr(MenusKey::ItemInspectFidelity)).on_select({
            let id = subject.id.clone();
            move || inspect_fidelity(model, id.clone())
        }));
        let state = model.with(|m| m.state);
        let reveal_id = subject.id.0.clone();
        items.push(
            MenuItem::new(tr(MenusKey::ItemRevealInFolder)).on_select(move || {
                crate::platform::duplicate_files::reveal(
                    state,
                    std::path::PathBuf::from(reveal_id.clone()),
                );
            }),
        );
    }
    items
}

/// The playlist rows: Move Up and Move Down on a known entry position, and
/// Remove from Playlist on every playlist row. Split out so the item list
/// stays readable as the surface grows.
fn playlist_entry_items(
    model: Stored<UiModel>,
    playlist: PlaylistId,
    subject: &TrackMenuSubject,
    items: &mut Vec<MenuItem>,
) {
    items.push(MenuItem::separator());
    if let Some(position) = subject.entry_position {
        let len = model.with(|m| {
            m.rt.session_views
                .playlist_view(&playlist)
                .map_or(0, |view| view.rows.len())
        });
        items.push(
            MenuItem::new(tr(MenusKey::ItemMoveUp))
                .disabled(position == 0)
                .on_select({
                    let playlist = playlist.clone();
                    move || {
                        if position > 0 {
                            crate::screens::playlists::reorder(
                                model,
                                playlist.clone(),
                                position,
                                position - 1,
                            );
                        }
                    }
                }),
        );
        items.push(
            MenuItem::new(tr(MenusKey::ItemMoveDown))
                .disabled(position + 1 >= len)
                .on_select({
                    let playlist = playlist.clone();
                    move || {
                        if position + 1 < len {
                            crate::screens::playlists::reorder(
                                model,
                                playlist.clone(),
                                position,
                                position + 1,
                            );
                        }
                    }
                }),
        );
    }
    items.push(
        MenuItem::new(tr(MenusKey::ItemRemoveFromPlaylist))
            .menu_shortcut(REMOVE)
            .on_select({
                let id = subject.id.clone();
                move || remove_from_playlist(model, playlist.clone(), id.clone())
            }),
    );
}

pub(crate) fn play(model: Stored<UiModel>, id: TrackId) {
    model.with(|m| m.rt.ui_transport.play(id));
}

pub(crate) fn play_next(model: Stored<UiModel>, id: TrackId) {
    model.with(|m| m.rt.ui_transport.play_next(id));
}

pub(crate) fn add_to_queue(model: Stored<UiModel>, id: TrackId) {
    model.with(|m| m.rt.ui_transport.add_to_queue(id));
}

/// Drop every track after the current one; the current keeps playing. With
/// no current track the whole queue clears (everything is upcoming), which
/// is the one case the old destructive clear is still reachable — labeled
/// "Clear queue" by the surface.
pub(crate) fn clear_upcoming(model: Stored<UiModel>) {
    model.with(|m| m.rt.ui_transport.clear_upcoming());
}

/// Remove the `position`-th upcoming track (0 = the next to play).
pub(crate) fn remove_upcoming(model: Stored<UiModel>, position: usize) {
    model.with(|m| m.rt.ui_transport.remove_upcoming(position));
}

/// Move the `position`-th upcoming track (0 = the next to play) to play
/// next, without duplicating it.
pub(crate) fn promote_upcoming(model: Stored<UiModel>, position: usize) {
    model.with(|m| m.rt.ui_transport.promote_upcoming(position));
}

/// Open an Up Next row's menu at the context event's page position. The
/// caller selects the row first; the items read the live window, so Play
/// now names the track the row shows.
pub(crate) fn open_queue_menu(model: Stored<UiModel>, position: usize, at: Point<Points>) {
    let items = queue_menu_items(model, position);
    drop(popup_menu_at(items, at));
}

/// An upcoming row's menu: play it now, move it to play next, or remove it.
/// Play now takes the row's track id; the other two address the same
/// upcoming window position the row does.
#[must_use]
pub(crate) fn queue_menu_items(model: Stored<UiModel>, position: usize) -> Vec<MenuItem> {
    let mut items = Vec::new();
    let id = model.with(|m| {
        m.signals()
            .playback
            .get_untracked()
            .up_next
            .get(position)
            .map(|track| track.id.clone())
    });
    if let Some(id) = id {
        items.push(
            MenuItem::new(tr(MenusKey::ItemPlayNow))
                .menu_shortcut(QUEUE_PLAY)
                .on_select(move || play(model, id.clone())),
        );
    }
    items.push(
        MenuItem::new(tr(MenusKey::ItemPlayNextQueue))
            .menu_shortcut(PLAY_NEXT)
            .on_select(move || promote_upcoming(model, position)),
    );
    items.push(
        MenuItem::new(tr(MenusKey::ItemRemoveFromQueue))
            .menu_shortcut(REMOVE)
            .on_select(move || remove_upcoming(model, position)),
    );
    items
}

/// Commit one track's favorite flag: the egui `commit_track_favorite` — one
/// immediate durable write through the mutations port (the committed
/// mutation bumps the generation, so the projections and the pump answer
/// with no caller action). A refusal is a sticky Error toast, the same
/// surface every other handler failure reports on.
pub(crate) fn set_favorite(model: Stored<UiModel>, id: TrackId, favorite: bool) {
    let state = model.with(|m| m.signals());
    let outcome = model.with(|m| m.rt.library_mutations.set_track_favorite(&id, favorite));
    if let Err(e) = outcome {
        tracing::warn!("Failed to commit the favorite flag for {}: {e}", id.0);
        crate::bridge::toasts::push(
            state,
            NoticeSeverity::Error,
            tr(MenusKey::ToastFavoriteTitle),
            error_text(&DetailMessage::new(MenusKey::ToastFavoriteBody, e.detail())),
        );
    }
}

pub(crate) fn remove_from_playlist(model: Stored<UiModel>, playlist: PlaylistId, id: TrackId) {
    let state = model.with(|m| m.signals());
    let outcome = model.with(|m| m.rt.playlists.remove_playlist_entries(&playlist, &id));
    if let Err(e) = outcome {
        tracing::warn!("Failed to remove the track from the playlist: {e}");
        crate::bridge::toasts::push(
            state,
            NoticeSeverity::Error,
            tr(MenusKey::ToastPlaylistTitle),
            error_text(&DetailMessage::new(MenusKey::ToastPlaylistBody, e.detail())),
        );
    }
}

/// One targeted `ReplayGain` measurement, submitted through the pass service
/// (the egui menu's command). The pass writes the measured pair itself.
pub(crate) fn measure_replaygain(model: Stored<UiModel>, id: TrackId) {
    model.with(|m| {
        if m.rt.session_views.selected_track(&id).is_some() {
            m.rt.passes
                .submit(riff_backend::app::replaygain_pass::PassCommand::Track(id));
        }
    });
}

/// One targeted Fidelity analysis, submitted unconditionally even when a
/// current Passport exists. The explicit-open seam selects the Track,
/// activates the Fidelity tab and unfolds the right pane first.
pub(crate) fn analyze_fidelity(model: Stored<UiModel>, id: TrackId) {
    let state = model.with(|m| m.signals());
    crate::screens::fidelity::analyze_track(model, state, id);
}

/// Open the Fidelity pane on one Track: select it, activate the Fidelity
/// tab and unfold the right pane, showing a current Passport or submitting
/// analysis when none exists. The explicit-open seam owns those rules.
pub(crate) fn inspect_fidelity(model: Stored<UiModel>, id: TrackId) {
    let state = model.with(|m| m.signals());
    crate::screens::fidelity::inspect_track(model, state, id);
}
