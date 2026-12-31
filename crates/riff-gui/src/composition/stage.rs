//! The Stage's occupant switch: which View surface is built for the active
//! Tool tab, moved out of the shell by ticket 09.
//!
//! The shell resolves the occupant from the view state (it is pure
//! vocabulary over the nav, the left tab and the smart-editing flag); the
//! composition maps it onto the surface. Adding a View surface is one arm
//! here plus the surface's own code.

use nsh_core::prelude::*;
use riff_backend::app::state::LibrarySection;
use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;

use riff_gui_shell::Focus;
use riff_gui_shell::surfaces::{StageOccupant, StageRefs};

/// The element the occupant's surface draws into the stage slot.
pub(crate) fn stage(
    occupant: &StageOccupant,
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    refs: StageRefs,
) -> AnyElement {
    match occupant {
        StageOccupant::DuplicateTracks => {
            riff_gui_screens::duplicate_tracks::screen(model, state, focus).into_element()
        }
        StageOccupant::SmartEditor => {
            riff_gui_screens::smart_playlists::editor::screen(model, state).into_element()
        }
        StageOccupant::NowPlaying => {
            riff_gui_screens::now_playing::screen(model, state, focus, refs.now_playing_close)
                .into_element()
        }
        StageOccupant::Settings => riff_gui_screens::settings::screen(model, state).into_element(),
        StageOccupant::Playlist(_) => {
            riff_gui_screens::playlists::stage(model, state, focus).into_element()
        }
        StageOccupant::SmartList(_) | StageOccupant::CustomList(_) => {
            riff_gui_screens::smart_playlists::stage(model, state, focus).into_element()
        }
        StageOccupant::PlaylistsEmpty => {
            riff_gui_screens::playlists::empty_stage(model, state).into_element()
        }
        StageOccupant::Folders => {
            riff_gui_screens::library::folders::stage(model, state, refs.tree, focus).into_element()
        }
        StageOccupant::Section(section) => match section {
            LibrarySection::AllTracks => {
                riff_gui_screens::library::list::stage(model, state, refs.list, focus)
                    .into_element()
            }
            _ => riff_gui_screens::library::browse::stage(model, state, *section, refs.list, focus)
                .into_element(),
        },
        StageOccupant::Flagged => {
            riff_gui_screens::library::flagged::screen(model, state, focus).into_element()
        }
    }
}
