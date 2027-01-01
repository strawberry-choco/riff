//! The app composition's install of the Track-menu effect registry.
//!
//! The bridge's [`riff_gui_bridge::intent`] seam is where the row adapter and
//! the Track-menu host hand an intent; this module is the one place that
//! names the functions which own the effects — the View surfaces' seams
//! (Fidelity analyze/inspect, the Inline Tag Editor's entry point, playlist
//! reorder) and the platform adapters (reveal in folder, move to Trash, the
//! folder picker). The app composition calls [`install`] once at mount, so
//! the bridge tree stays free of `screens::`, `shell::` and `platform::`
//! paths.
//!
//! No DI framework: the one handler is a closure written here, and the
//! registry takes it as a value.

use std::rc::Rc;

use nsh_core::prelude::*;
use riff_gui_model::TagEditTarget;
use riff_gui_model::intent::{PlatformIntent, QueueRowIntent, TrackMenuIntent};

use riff_gui_bridge::UiModel;
use riff_gui_bridge::intent::{IntentHandler, IntentRegistry, PlatformHandler, QueueRowHandler};
use riff_gui_bridge::menus::track;
use riff_gui_bridge::state::UiState;

/// Build the handler that owns every Track-menu intent.
///
/// The intents that are pure transport or store calls stay in the bridge's
/// menus module; the ones that reach a View surface or a platform adapter
/// are answered here, so the bridge never names them.
#[must_use]
fn handler() -> IntentHandler {
    Rc::new(
        move |model: Stored<UiModel>, state: UiState, intent: &TrackMenuIntent| match intent {
            TrackMenuIntent::Play(id) => track::play(model, id.clone()),
            TrackMenuIntent::PlayNext(id) => track::play_next(model, id.clone()),
            TrackMenuIntent::AddToQueue(id) => track::add_to_queue(model, id.clone()),
            TrackMenuIntent::SetFavorite {
                track: id,
                favorite,
            } => {
                track::set_favorite(model, id.clone(), *favorite);
            }
            TrackMenuIntent::RemoveFromPlaylist {
                playlist,
                track: id,
            } => {
                track::remove_from_playlist(model, playlist.clone(), id.clone());
            }
            TrackMenuIntent::ReorderUp { playlist, from } => {
                // The menu disables Move Up on the first entry; the guard
                // keeps the same rule when the intent arrives from elsewhere.
                if *from > 0 {
                    riff_gui_screens::playlists::reorder(model, playlist.clone(), *from, from - 1);
                }
            }
            TrackMenuIntent::ReorderDown { playlist, from } => {
                // Move Down is disabled on the last entry; the registry keeps
                // the same boundary the menu's disabled state enforces.
                let len = model.with(|m| {
                    m.rt.session_views
                        .playlist_view(playlist)
                        .map_or(0, |view| view.rows.len())
                });
                if from + 1 < len {
                    riff_gui_screens::playlists::reorder(model, playlist.clone(), *from, from + 1);
                }
            }
            TrackMenuIntent::EditTags(id) => {
                riff_gui_screens::inspector::tag_editor::begin(
                    model,
                    TagEditTarget::Track(id.clone()),
                );
            }
            TrackMenuIntent::MeasureReplayGain(id) => {
                track::measure_replaygain(model, id.clone());
            }
            TrackMenuIntent::AnalyzeFidelity(id) => {
                riff_gui_screens::fidelity::analyze_track(model, state, id.clone());
            }
            TrackMenuIntent::InspectFidelity(id) => {
                riff_gui_screens::fidelity::inspect_track(model, state, id.clone());
            }
            TrackMenuIntent::RevealInFolder(id) => {
                crate::platform::duplicate_files::reveal(
                    state,
                    std::path::PathBuf::from(id.0.clone()),
                );
            }
            TrackMenuIntent::TrashTracks(items) => {
                crate::platform::duplicate_files::trash_tracks(model, state, items.clone());
            }
            TrackMenuIntent::PickFolders => {
                crate::platform::library_paths::pick_folders(model, state);
            }
        },
    )
}

/// Build the handler that owns every queue-row verb. The transport calls live
/// in the bridge's menus module; the seam keeps the queue verbs in one place
/// beside the Track-menu intents.
#[must_use]
fn queue_handler() -> QueueRowHandler {
    Rc::new(
        move |model: Stored<UiModel>, _state: UiState, intent: &QueueRowIntent| match intent {
            QueueRowIntent::Play(position) => {
                if let Some(id) = model.with(|m| {
                    m.signals()
                        .playback
                        .get_untracked()
                        .up_next
                        .get(*position)
                        .map(|track| track.id.clone())
                }) {
                    track::play(model, id);
                }
            }
            QueueRowIntent::Promote(position) => track::promote_upcoming(model, *position),
            QueueRowIntent::Remove(position) => track::remove_upcoming(model, *position),
            QueueRowIntent::Clear => track::clear_upcoming(model),
        },
    )
}

/// Build the handler that owns every platform effect a View surface asks
/// for by name: revealing a file in the system file manager, registering a
/// typed library path, and opening the system folder picker to locate a
/// Library Path. The adapters own the effects; the surfaces ask for them by
/// name, so no surface names the platform.
#[must_use]
fn platform_handler() -> PlatformHandler {
    Rc::new(
        move |model: Stored<UiModel>, state: UiState, intent: &PlatformIntent| match intent {
            PlatformIntent::RevealPath(path) => {
                crate::platform::duplicate_files::reveal(state, path.clone());
            }
            PlatformIntent::AddLibraryPath(path) => {
                // The acceptance rule owns the report and the draft: it
                // clears the typed field only when it accepted the path.
                crate::platform::library_paths::accept_paths(
                    model,
                    state,
                    std::slice::from_ref(path),
                );
            }
            PlatformIntent::PickLocateFolder { id, label } => {
                crate::platform::library_paths::pick_locate_folder(
                    model,
                    state,
                    id.clone(),
                    label.clone(),
                );
            }
        },
    )
}

/// Install the app composition's registry. Idempotent: the last install wins.
pub fn install() {
    riff_gui_bridge::intent::install(
        IntentRegistry::with_handler(handler())
            .with_queue_handler(queue_handler())
            .with_platform_handler(platform_handler()),
    );
}
