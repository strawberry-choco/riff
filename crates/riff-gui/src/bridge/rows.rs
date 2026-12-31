//! The app-side half of the track row: the availability lookup the row's
//! `offline` flag comes from, the selection write, and the builder that
//! turns the app's state into the components crate's props.
//!
//! The row itself lives in `riff_gui_components::track_row` and reads no
//! app state; everything here that needs the bridge, the shell or the menus
//! stays on this side of the edge.

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::domain::PlaylistId;
use riff_backend::domain::Track;
use riff_backend::domain::TrackId;
use riff_gui_components::track_row::{self, RowActions, RowMode, RowProps, TrackRowView};

use crate::bridge::UiModel;
use crate::bridge::intent;
use crate::bridge::state::UiState;
use crate::shell::{Focus, Slot};

/// The row's cursor slot: its listing's stage column (the
/// [`riff_gui_model::stage_plan_parts`] index the listing is drawn in) and the
/// row's index in that listing. The flat and album-listing stages are the
/// plan's single column, 0; a browse plan's Tracks column carries its own
/// index.
#[must_use]
pub(crate) fn row_slot(column: usize, index: usize) -> Slot {
    Slot::Stage { column, row: index }
}

/// One row's display facts with its Library Path availability resolved from
/// the Library Session's cached availability decisions: a Track under a
/// non-Available Library Path is marked Offline before any playback attempt.
#[must_use]
pub fn track_row_of(model: Stored<UiModel>, track: &Track, index: usize) -> TrackRowView {
    let mut row = TrackRowView::of(track, index);
    row.offline = model.with(|m| {
        let library = m.rt.library.lock_or_recover();
        !library.library_paths.is_path_available(&track.file_path)
    });
    row
}

/// One selection: the egui row's click write, through the library guard and
/// `apply` shape — a selection write mutates no store, so the pump is not
/// its carrier). A row press updates an already-open Properties pane; it
/// never opens or folds the pane itself.
pub(crate) fn select_track(model: Stored<UiModel>, id: TrackId) {
    let selection = model.with(|m| m.state.selection);
    model.with(|m| {
        m.rt.library.lock_or_recover().selected_track = Some(id.clone());
    });
    selection.set(Some(id));
}

/// The app's track row: the components crate's row with the app's state
/// resolved into its props. `facts` is the caller's one display model;
/// `column` is the stage column the listing is drawn in; `playlist` is the
/// user playlist the row is an entry of, when it is one.
pub fn row_of(
    model: Stored<UiModel>,
    state: UiState,
    mode: RowMode,
    column: usize,
    facts: impl Fn() -> TrackRowView + Clone + 'static,
    focus: Focus,
    playlist: Option<PlaylistId>,
) -> impl IntoElement {
    let playback = state.playback;
    let lookup = crate::bridge::covers::cover_lookup(model, state.covers);
    let actions = RowActions {
        on_select: std::sync::Arc::new(move |id: TrackId| select_track(model, id)),
        on_play: std::sync::Arc::new(move |id: TrackId| {
            intent::apply(
                model,
                state,
                &riff_gui_model::intent::TrackMenuIntent::Play(id),
            );
        }),
        on_favorite: std::sync::Arc::new(move |id: TrackId, favorite: bool| {
            intent::apply(
                model,
                state,
                &riff_gui_model::intent::TrackMenuIntent::SetFavorite {
                    track: id,
                    favorite,
                },
            );
        }),
        on_menu: std::sync::Arc::new(
            move |row: &TrackRowView, playlist: Option<PlaylistId>, at: Point<Points>| {
                let subject = crate::bridge::menus::track::TrackMenuSubject {
                    id: row.id.clone(),
                    favorite: row.favorite,
                    resolved: !row.missing,
                    entry_position: playlist.as_ref().map(|_| row.index),
                    playlist,
                };
                crate::bridge::menus::track::open_track_menu(model, subject, at);
            },
        ),
    };
    track_row::row_of(
        RowProps {
            palette: state.palette,
            selection: state.selection,
            mode,
            playlist,
            cover_requested: riff_gui_model::COVER_THUMB,
        },
        facts,
        move |id: &TrackId| {
            playback
                .get()
                .current
                .as_ref()
                .is_some_and(|current| current.id == *id)
        },
        move |index: usize| focus.is(row_slot(column, index)),
        lookup,
        actions,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rows_ring_names_the_stage_column_it_is_drawn_in() {
        assert_eq!(
            row_slot(2, 7),
            Slot::Stage { column: 2, row: 7 },
            "a browse plan's Tracks column keeps its plan index"
        );
        assert_eq!(
            row_slot(0, 0),
            Slot::Stage { column: 0, row: 0 },
            "the flat and album listings are the single column"
        );
    }
}
