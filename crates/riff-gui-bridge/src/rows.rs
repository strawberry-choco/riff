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

use crate::UiModel;
use crate::intent;
use crate::state::UiState;

/// Whether the traversal stands on one row of a listing: a closure the
/// caller (the shell, over its own `Focus` handle) supplies, so the row
/// builder never names the shell's focus type.
pub type RowFocus = std::sync::Arc<dyn Fn(usize) -> bool>;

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
/// never opens or folds the pane itself. When the selection actually
/// changes, the Fidelity pane's held visuals and its two disclosures are
/// dropped so a new Track starts collapsed.
pub fn select_track(model: Stored<UiModel>, id: TrackId) {
    let selection = model.with(|m| m.state.selection);
    let changed = selection.get_untracked().as_ref() != Some(&id);
    model.with(|m| {
        m.rt.library.lock_or_recover().selected_track = Some(id.clone());
    });
    selection.set(Some(id));
    if changed {
        crate::fidelity::drop_visuals(model, model.with(|m| m.state));
    }
}

/// The app's track row: the components crate's row with the app's state
/// resolved into its props. `facts` is the caller's one display model;
/// `focused` answers
/// whether the traversal stands on a row index (the shell supplies it over
/// its own focus handle); `playlist` is the user playlist the row is an
/// entry of, when it is one.
pub fn row_of(
    model: Stored<UiModel>,
    state: UiState,
    mode: RowMode,
    facts: impl Fn() -> TrackRowView + Clone + 'static,
    focused: RowFocus,
    playlist: Option<PlaylistId>,
) -> impl IntoElement {
    let playback = state.playback;
    let lookup = crate::covers::cover_lookup(model, state.covers);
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
                let subject = crate::menus::track::TrackMenuSubject {
                    id: row.id.clone(),
                    favorite: row.favorite,
                    resolved: !row.missing,
                    entry_position: playlist.as_ref().map(|_| row.index),
                    playlist,
                };
                crate::menus::track::open_track_menu(model, subject, at);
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
        move |index: usize| focused(index),
        lookup,
        actions,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_row_focus_is_the_callers_closure() {
        // The shell supplies the focus predicate as data; the bridge never
        // names the shell's `Focus` or `Slot`. A closure that names one row
        // is the only thing the builder asks.
        let focused: RowFocus = std::sync::Arc::new(|index| index == 7);
        assert!(focused(7), "the row the shell says is focused");
        assert!(!focused(0), "the other rows are not focused");
    }
}
