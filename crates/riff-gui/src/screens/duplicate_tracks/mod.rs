//! The Duplicates tool tab: the pane's scope, search, sort, pass control,
//! coverage and group rows, and the stage's group decision, copy rows,
//! failed-read review and empty states.
//!
//! The active Duplicates left tab is the source of truth for the split view
//! and the projection: selecting the tab lands here, the pump reads the
//! projection while the tab is active or Settings → Library is showing, and
//! Escape returns to the previously active navigation tab without changing
//! the pane's folded state.

mod pane;
mod pass;
mod resolve;
pub(crate) mod selection;
mod stage;

use nsh_core::prelude::*;
use riff_backend::domain::messages::LibraryKey;

use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;
use riff_gui_shell::Focus;

pub use pass::coverage_line;
pub(crate) use pass::pass_control;

/// Escape's stage-overlay layer: leave the Duplicates view for the
/// previously active navigation tab (Library when none) without touching
/// the pane's folded state.
pub(crate) fn dismiss_escape(model: Stored<UiModel>, state: UiState) -> bool {
    if !riff_gui_bridge::duplicates::stage_active(&state) {
        return false;
    }
    riff_gui_bridge::duplicates::clear_selection(state);
    riff_gui_shell::tool_tabs::leave_duplicates(model, state);
    true
}

/// The Duplicates left pane: the scope and pass controls when Library Paths
/// exist, the search and sort controls, the coverage and status lines, and
/// the Duplicate Group rows in a virtualized list.
pub(crate) fn pane(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    pane::pane(model, state, focus)
}

/// The stage: the selected group's title, action bands and copy rows, the
/// failed-read review, or the shared empty state for the scope.
pub fn screen(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    stage::screen(model, state, focus)
}

/// The row verb dispatch for the Duplicate Tracks stage: its single column
/// runs the standard track verbs on the selected group's copy. Group rows
/// are pane rows and go through `sidebar::activate`; Delete and Backspace
/// reach the copy selection's Trash confirmation instead of the no-op track
/// verb.
pub(crate) fn row_verb(
    model: Stored<UiModel>,
    state: UiState,
    row: usize,
    verb: riff_gui_model::intent::RowVerb,
) {
    let Some(group) = riff_gui_bridge::duplicates::selected_group(&state) else {
        return;
    };
    if verb == riff_gui_model::intent::RowVerb::Remove {
        resolve::trash_row(model, state, &group, row);
        return;
    }
    let Some(copy) = group.copies.get(row) else {
        return;
    };
    riff_gui_shell::actions::track_verb(model, &copy.track, verb);
}

/// The group row's label, shared by the row and its menu affordance.
#[must_use]
pub(crate) fn group_label(group: &riff_backend::app::views::DuplicateGroupView) -> String {
    riff_gui_model::i18n::tr_args(
        LibraryKey::DuplicateGroupLabel,
        &[
            ("title", group.title.clone()),
            ("artist", group.artist.clone()),
            (
                "tracks",
                riff_gui_model::i18n::tr_plural(
                    LibraryKey::DuplicateTrackCount,
                    group.track_count() as u64,
                    &[],
                ),
            ),
        ],
    )
}
