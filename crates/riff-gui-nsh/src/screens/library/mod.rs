//! The Library stage's screens: the stage table's listings — the flat All
//! Tracks stage ([`list`]), the browse drill-downs ([`browse`]), the
//! Folders tree ([`folders`]), and the search flow the titlebar field
//! drives ([`search`]).

use nsh_core::prelude::*;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;

pub mod browse;
pub mod folders;
pub mod list;
pub mod search;

/// The one sentence every empty library surface says: where a folder is
/// added. Settings → Library owns the add control, so no sidebar copy
/// competes with it.
pub(crate) const ADD_FOLDER_HINT: &str =
    "Add a folder in Settings \u{2192} Library to start scanning your library.";

/// The first-run empty state's one action: open Settings on its Library
/// page, where the add field and the folder picker live. Adding a folder
/// stays Settings' job; this is only the way there.
pub(crate) fn open_library_settings(model: Stored<UiModel>, state: UiState) -> AnyElement {
    crate::screens::settings::primary_row(
        state,
        "empty-open-library-settings",
        "Open Library settings",
        move || crate::screens::settings::open_library(model, state),
    )
    .into_element()
}
