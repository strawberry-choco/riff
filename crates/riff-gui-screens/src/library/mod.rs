//! The Library stage's screens: the stage table's listings, the flat All
//! Tracks stage ([`mod@list`]), the browse drill-downs ([`browse`]), the
//! Folders tree ([`folders`]), and the search flow the titlebar field
//! drives ([`search`]).

use nsh_core::prelude::*;
use riff_backend::domain::messages::LibraryKey;

use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;
use riff_gui_components::button::{self, Density, Weight};
use riff_gui_model::SettingsPage;
use riff_gui_model::i18n::tr;
use riff_gui_theme::tokens;

pub mod browse;
pub mod flagged;
pub mod folders;
pub mod list;
pub mod search;

/// The one sentence every empty library surface says: where a folder is
/// added. The primary action opens the native picker; Settings keeps the
/// typed-path fallback.
pub(crate) const ADD_FOLDER_HINT: LibraryKey = LibraryKey::EmptyAddFolderHint;

/// The first-run empty state's primary action: open the native folder
/// picker, the shortest path from an empty library to a scan. A platform
/// whose dialog errors lands on Settings, Library, where the typed field
/// takes the same path.
pub(crate) fn add_music_folder(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let label = tr(LibraryKey::AddMusicFolder);
    button::text(
        state.palette,
        "empty-add-music-folder",
        label.clone(),
        label,
        Weight::Primary,
        Density::Standard,
        move || {
            riff_gui_bridge::intent::apply(
                model,
                state,
                &riff_gui_model::intent::TrackMenuIntent::PickFolders,
            );
        },
    )
    .into_element()
}

/// The first-run empty state's secondary path: open Settings on its Library
/// page, for a typed path, a rescan, or a platform without a working picker.
pub(crate) fn open_library_settings(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let label = tr(LibraryKey::OpenLibrarySettings);
    button::text(
        state.palette,
        "empty-open-library-settings",
        label.clone(),
        label,
        Weight::Secondary,
        Density::Standard,
        move || {
            let _ =
                riff_gui_shell::tool_tabs::open_settings(model, state, Some(SettingsPage::Library));
        },
    )
    .into_element()
}

/// The pair every first-run empty state offers: adding a folder is the
/// task, Settings is the fallback. One row so the two read as one choice.
pub(crate) fn empty_actions(model: Stored<UiModel>, state: UiState) -> AnyElement {
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .test_id("empty-actions")
        .child(add_music_folder(model, state))
        .child(open_library_settings(model, state))
        .into_element()
}
