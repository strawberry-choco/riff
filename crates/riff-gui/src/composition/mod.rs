//! The frontend's composition: the one place that names a View surface and
//! hands it to the shell.
//!
//! The shell owns the chrome, the traversal, the focus-request mapping and
//! the window-frame loop, and names no View surface. This module owns the
//! Stage's occupant switch ([`stage`]), the Escape chain
//! ([`escape`]), the row activation dispatch ([`rows`]) and the install
//! hook that wires the platform adapters, the intent registry and the
//! tab-activation choreography's effects. Adding a View surface is one arm
//! in [`stage`] plus the surface's own code.

mod escape;
mod rows;
mod shape;
mod stage;

use nsh_core::prelude::*;
use riff_backend::app::state::ViewMode;
use riff_backend::domain::PlaylistId;
use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;
use riff_gui_model::LeftTab;
use riff_gui_model::intent::RowVerb;

use riff_gui_shell::surfaces::{QueueRefs, StageOccupant, StageRefs, Surfaces};
use riff_gui_shell::tree::FolderTree;
use riff_gui_shell::{Focus, Shape, Slot};

/// The shell's View-surface seam over this crate's screens: the one
/// implementation of [`Surfaces`].
struct AppSurfaces;

static APP_SURFACES: AppSurfaces = AppSurfaces;

/// The shell's View-surface seam: what `riff_gui_shell::install` takes at
/// mount.
#[must_use]
pub fn surfaces() -> &'static dyn Surfaces {
    &APP_SURFACES
}

impl Surfaces for AppSurfaces {
    /// The composition's install hook, at the position the shell used to call
    /// the platform adapters from: the platform adapters, the intent
    /// registry's handler, the locale and tray effect wiring and the
    /// tab-activation choreography's view-mode effect.
    fn install(&self, model: Stored<UiModel>) {
        let state = model.with(|m| m.signals());
        crate::platform::install(model);
        // The Track-menu effect registry: the app composition installs its
        // one handler here, the one mount path every harness and the app
        // share. Idempotent: the last install wins.
        crate::intent_registry::install();
        effect(move || {
            let _ = nsh_core::element::locale();
            crate::platform::tray::install(model);
        });
        // The view-mode choreography: the bridge publishes the view-mode
        // change it already publishes (the nav signal's `view_mode`) and this
        // effect is the composition's reaction to it — the same one the
        // tab-switch handlers run. A view-mode move closes the Smart Playlist
        // editor, and landing back on Library while the Duplicates tab is
        // active refreshes the Duplicate Tracks projection. The last seen mode
        // is tracked beside the signal so the effect runs only on a real move.
        // Seeded with the mode at mount: the first run is not a move, so it
        // neither closes an open draft nor refreshes a projection.
        let last_view_mode = stored(state.nav.get_untracked().view_mode);
        effect(move || {
            let mode = state.nav.get().view_mode;
            if last_view_mode.replace(mode) == mode {
                return;
            }
            riff_gui_bridge::smart_editor::close(state);
            if mode == ViewMode::Library && state.left_tab.get_untracked() == LeftTab::Duplicates {
                riff_gui_bridge::duplicates::refresh_projection(model, state);
            }
        });
    }

    fn stage(
        &self,
        occupant: &StageOccupant,
        model: Stored<UiModel>,
        state: UiState,
        focus: Focus,
        refs: StageRefs,
    ) -> AnyElement {
        stage::stage(occupant, model, state, focus, refs)
    }

    fn view_sheets(&self, model: Stored<UiModel>, state: UiState) -> Vec<AnyElement> {
        vec![
            riff_gui_screens::fidelity::spectrogram_popup(model, state).into_element(),
            riff_gui_screens::inspector::cover_popup(model, state).into_element(),
        ]
    }

    fn escape(
        &self,
        model: Stored<UiModel>,
        state: UiState,
        focus: Signal<Option<Slot>>,
        search: ElementRef,
    ) {
        escape::handle(model, state, focus, search);
    }

    fn row_verb(
        &self,
        model: Stored<UiModel>,
        state: UiState,
        focus: Signal<Option<Slot>>,
        verb: RowVerb,
    ) {
        rows::row(model, state, focus, verb);
    }

    fn toggle_now_playing(&self, model: Stored<UiModel>, state: UiState) {
        if state.nav.get().view_mode == ViewMode::NowPlaying {
            riff_gui_screens::now_playing::close(model, state);
        } else {
            riff_gui_screens::now_playing::open(model, state);
        }
    }

    fn shape(&self, state: &UiState) -> Shape {
        shape::shape(state)
    }

    fn folder_tree(&self, state: &UiState) -> Option<FolderTree> {
        shape::folder_tree(state)
    }

    fn toggle_folder(&self, model: Stored<UiModel>, path: std::path::PathBuf) {
        riff_gui_screens::library::folders::toggle_folder(model, path);
    }

    fn queue_refs(&self) -> QueueRefs {
        riff_gui_screens::queue::refs()
    }

    fn queue_reveal(&self, focus: Focus, rows: QueueRefs) {
        riff_gui_screens::queue::reveal(focus, rows);
    }

    fn queue_panel(
        &self,
        model: Stored<UiModel>,
        state: UiState,
        focus: Focus,
        rows: QueueRefs,
        width: f32,
    ) -> AnyElement {
        riff_gui_screens::queue::panel(model, state, focus, rows, width).into_element()
    }

    fn queue_dismiss(&self, model: Stored<UiModel>, state: UiState) -> bool {
        riff_gui_screens::queue::dismiss_escape(model, state)
    }

    fn inspector_panel(&self, model: Stored<UiModel>, state: UiState) -> AnyElement {
        riff_gui_screens::inspector::panel(model, state).into_element()
    }

    fn inspector_rail(&self, model: Stored<UiModel>, state: UiState, focus: Focus) -> AnyElement {
        riff_gui_screens::inspector::rail(model, state, focus).into_element()
    }

    fn inspector_activate(&self, model: Stored<UiModel>, state: UiState, at: usize) {
        riff_gui_screens::inspector::activate_at(model, state, at);
    }

    fn toggle_properties(&self, model: Stored<UiModel>, state: UiState) {
        riff_gui_screens::inspector::toggle_properties(model, state);
    }

    fn tag_editor_cancel(&self, model: Stored<UiModel>) {
        riff_gui_screens::inspector::tag_editor::cancel(model);
    }

    fn dismiss_surface(&self, model: Stored<UiModel>, state: UiState) -> bool {
        escape::dismiss_screen(model, state)
    }

    fn accept_drop(&self, model: Stored<UiModel>, state: UiState, uris: &[String]) {
        crate::platform::library_paths::accept_drop(model, state, uris);
    }

    fn search_input(&self, model: Stored<UiModel>, text: &str) {
        riff_gui_screens::library::search::query_input(model, text);
    }

    fn search_escape(&self, model: Stored<UiModel>, search: ElementRef) {
        riff_gui_screens::library::search::escape(model, search);
    }

    fn search_retarget(&self, model: Stored<UiModel>, state: UiState) -> bool {
        riff_gui_screens::library::search::retarget(model, state)
    }

    fn open_settings(&self, model: Stored<UiModel>, state: UiState) {
        riff_gui_screens::settings::open(model, state);
    }

    fn view_pane(
        &self,
        tab: LeftTab,
        model: Stored<UiModel>,
        state: UiState,
        focus: Focus,
    ) -> AnyElement {
        match tab {
            LeftTab::Duplicates => {
                riff_gui_screens::duplicate_tracks::pane(model, state, focus).into_element()
            }
            _ => riff_gui_screens::library::flagged::pane(model, state, focus).into_element(),
        }
    }

    fn playlist_error_line(&self, state: UiState) -> AnyElement {
        riff_gui_screens::playlists::error_line(state)
    }

    fn editor_edit_list(&self, model: Stored<UiModel>, state: UiState, id: PlaylistId) {
        riff_gui_screens::smart_playlists::editor::edit_list(model, state, id);
    }

    fn editor_open_list(&self, model: Stored<UiModel>, state: UiState, id: PlaylistId) {
        riff_gui_screens::smart_playlists::editor::open_list(model, state, id);
    }

    fn smart_duplicate(&self, model: Stored<UiModel>, state: UiState, id: &PlaylistId) {
        riff_gui_screens::smart_playlists::duplicate(model, state, id);
    }

    fn smart_request_delete(&self, model: Stored<UiModel>, state: UiState, id: &PlaylistId) {
        riff_gui_screens::smart_playlists::request_delete(model, state, id);
    }
}
