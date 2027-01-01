//! The View-surface seam: every function the shell needs from a View
//! surface, implemented once by the app crate's composition
//! (`crate::composition`).
//!
//! The shell owns the chrome, the traversal, the focus-request mapping and
//! the window-frame loop; it names no View surface. The composition owns
//! which View surface fills the Stage, the Escape chain's View layers, the
//! row activation dispatch and the tab-activation choreography, and hands
//! the shell one [`Surfaces`] value at mount. Adding a View surface is one
//! wiring site there plus the surface's own code.

use std::rc::Rc;

use nsh_core::prelude::*;
use riff_backend::app::state::{LibrarySection, ViewMode};
use riff_backend::domain::{PlaylistId, SmartPlaylistKind};
use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;
use riff_gui_model::intent::RowVerb;
use riff_gui_model::{LeftTab, NavView};

use super::tree::FolderTree;
use super::{Focus, Shape, Slot};

/// Which top-level surface the stage slot mounts. The shell resolves it from
/// the view state; the composition builds the element for it. It names only
/// the fields that change the surface itself, so a selection write inside the
/// browse columns leaves the composed tree mounted and the columns' `each`
/// diffs in place instead of remounting every column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageOccupant {
    /// The Smart Playlist editor on the stage: the `+` route's new draft or a
    /// saved list's Edit. It is a stage occupant of its own, so it wins over
    /// whichever View the nav names.
    SmartEditor,
    NowPlaying,
    Settings,
    /// The Duplicate Tracks split stage owned by the active Duplicates tab.
    DuplicateTracks,
    Playlist(PlaylistId),
    SmartList(SmartPlaylistKind),
    CustomList(PlaylistId),
    /// The Playlists tab with no playlist to show: its stage empty state.
    PlaylistsEmpty,
    Folders,
    Section(LibrarySection),
    /// The Flagged Tracks review owned by the Flagged Tracks tab.
    Flagged,
}

impl StageOccupant {
    /// The occupant the view state names: the smart editor wins over the
    /// nav's View, Now Playing over the left tab, and the left tab decides
    /// the rest.
    #[must_use]
    pub(crate) fn of(nav: &NavView, smart_editing: bool, left_tab: LeftTab) -> Self {
        if smart_editing {
            return Self::SmartEditor;
        }
        if nav.view_mode == ViewMode::NowPlaying {
            return Self::NowPlaying;
        }
        match left_tab {
            LeftTab::Library => {
                if nav.browse_mode == riff_backend::app::state::BrowseMode::Folders {
                    Self::Folders
                } else {
                    Self::Section(nav.library_section)
                }
            }
            LeftTab::SmartLists => match &nav.open {
                Some(riff_gui_model::OpenedList::SmartList(kind)) => Self::SmartList(*kind),
                Some(riff_gui_model::OpenedList::CustomList(id)) => Self::CustomList(id.clone()),
                _ => Self::SmartList(riff_backend::domain::SmartPlaylistKind::RecentlyAdded),
            },
            LeftTab::Playlists => match &nav.open {
                Some(riff_gui_model::OpenedList::Playlist(id)) => Self::Playlist(id.clone()),
                _ => Self::PlaylistsEmpty,
            },
            LeftTab::Duplicates => Self::DuplicateTracks,
            LeftTab::Flagged => Self::Flagged,
            LeftTab::Settings => Self::Settings,
        }
    }
}

/// One element ref per addressable queue segment row. Segment row 0 is the
/// pinned current track while it is drawn; with no current track it is the
/// first upcoming row. Both queue surfaces draw the same rows, so both own
/// one set: a step onto a row asks the element's enclosing scroll to show it.
pub type QueueRefs = Rc<Vec<ElementRef>>;

/// The element refs the stage surfaces draw their rows into: the flat
/// listing's, the folder tree's and Now Playing's close control's.
#[derive(Clone, Copy)]
pub struct StageRefs {
    /// The flat listing's row ref, which the arrow step scrolls.
    pub list: ElementRef,
    /// The folder tree's scroll region, which the tree's own step reveals in.
    pub tree: ElementRef,
    /// Now Playing's close control, which a keyboard open focuses.
    pub now_playing_close: ElementRef,
}

/// The shell's contract with the View surfaces: what the shell asks the
/// composition for, and nothing else. The shell's own contract — traversal
/// slots, the pane-shell chrome, the focus-request mapping and the
/// window-frame loop — stays in the shell and is what the surfaces consume.
pub trait Surfaces: 'static {
    /// The composition's install hook: the platform adapters, the intent
    /// registry's handler, the locale and tray effect wiring and the
    /// tab-activation choreography's effects. Runs once per shell mount, so
    /// every harness that mounts the shell gets the same wiring the app does.
    fn install(&self, model: Stored<UiModel>);

    /// The Stage's content for the resolved occupant.
    fn stage(
        &self,
        occupant: &StageOccupant,
        model: Stored<UiModel>,
        state: UiState,
        focus: Focus,
        refs: StageRefs,
    ) -> AnyElement;

    /// The View-owned modal sheets mounted beside the shell's own sheets: the
    /// enlarged spectrogram popup and the enlarged cover popup. Each is a
    /// `dynamic` layer that presents itself only while its flag holds.
    fn view_sheets(&self, model: Stored<UiModel>, state: UiState) -> Vec<AnyElement>;

    /// Escape's ordered chain: the layers the View surfaces own, in their
    /// documented order. The shell's own layers run around it.
    fn escape(
        &self,
        model: Stored<UiModel>,
        state: UiState,
        focus: Signal<Option<Slot>>,
        search: ElementRef,
    );

    /// One traversal-focused stage or queue row's verb.
    fn row_verb(
        &self,
        model: Stored<UiModel>,
        state: UiState,
        focus: Signal<Option<Slot>>,
        verb: RowVerb,
    );

    /// The now-playing zone and the expand toggle: the enlarged view when it
    /// is not up, the library when it is.
    fn toggle_now_playing(&self, model: Stored<UiModel>, state: UiState);

    /// The traversal's live shape: the chrome's availability, the sidebar's
    /// row count and the stage's row count per column, built from the signal
    /// bundle. The shell's steps and its clamp walk consume it.
    fn shape(&self, state: &UiState) -> Shape;

    /// The folder tree's rows and the content offset each is revealed at, or
    /// `None` when the Folders stage does not own the stage. The shell's
    /// Left/Right grammar and its reveal read these values.
    fn folder_tree(&self, state: &UiState) -> Option<FolderTree>;

    /// Toggle a folder's expansion (the tree's Left/Right grammar's own
    /// effect: the row press performs the same write).
    fn toggle_folder(&self, model: Stored<UiModel>, path: std::path::PathBuf);

    /// A fresh set of queue row refs, one per addressable queue row.
    fn queue_refs(&self) -> QueueRefs;

    /// Scroll the traversal's queue row into view, watching the cursor.
    fn queue_reveal(&self, focus: Focus, rows: QueueRefs);

    /// The Up Next panel's card.
    fn queue_panel(
        &self,
        model: Stored<UiModel>,
        state: UiState,
        focus: Focus,
        rows: QueueRefs,
        width: f32,
    ) -> AnyElement;

    /// Up Next's Escape layer: close the panel and report whether it was
    /// open, so the shell can land the cursor back on the queue toggle.
    fn queue_dismiss(&self, model: Stored<UiModel>, state: UiState) -> bool;

    /// The right pane's shared slot: Properties or Fidelity by the active
    /// right tab.
    fn inspector_panel(&self, model: Stored<UiModel>, state: UiState) -> AnyElement;

    /// The right tool rail.
    fn inspector_rail(&self, model: Stored<UiModel>, state: UiState, focus: Focus) -> AnyElement;

    /// Enter/Space on a traversal-focused right-rail tab.
    fn inspector_activate(&self, model: Stored<UiModel>, state: UiState, at: usize);

    /// Ctrl+I: the Properties toggle.
    fn toggle_properties(&self, model: Stored<UiModel>, state: UiState);

    /// Escape's inline-edit layer: cancel the tag editor while the inspector
    /// stays open.
    fn tag_editor_cancel(&self, model: Stored<UiModel>);

    /// Escape's stage-overlay layer: Now Playing, the Duplicate Tracks stage,
    /// Settings, the Smart Playlist editor and the active right-pane tab, in
    /// that order.
    fn dismiss_surface(&self, model: Stored<UiModel>, state: UiState) -> bool;

    /// A file-drop gesture: the platform adapters accept the dropped URIs as
    /// library paths. The shell owns the gesture, the composition owns the
    /// platform acceptance rule.
    fn accept_drop(&self, model: Stored<UiModel>, state: UiState, uris: &[String]);

    /// The search field's keystroke: write the query and retarget the listing.
    fn search_input(&self, model: Stored<UiModel>, text: &str);

    /// Escape's search layer: clear the query and blur the field.
    fn search_escape(&self, model: Stored<UiModel>, search: ElementRef);

    /// Land the Library listing the query filters; whether it landed.
    fn search_retarget(&self, model: Stored<UiModel>, state: UiState) -> bool;

    /// Open the Settings tab on its remembered page.
    fn open_settings(&self, model: Stored<UiModel>, state: UiState);

    /// The View-owned left panes: the Duplicate Tracks pane and the Flagged
    /// Tracks pane. The shell's own tabs keep their panes.
    fn view_pane(
        &self,
        tab: LeftTab,
        model: Stored<UiModel>,
        state: UiState,
        focus: Focus,
    ) -> AnyElement;

    /// The Playlists pane's error line.
    fn playlist_error_line(&self, state: UiState) -> AnyElement;

    /// Open a saved custom list's rule editor.
    fn editor_edit_list(&self, model: Stored<UiModel>, state: UiState, id: PlaylistId);

    /// Open a saved custom list on the stage.
    fn editor_open_list(&self, model: Stored<UiModel>, state: UiState, id: PlaylistId);

    /// Duplicate a saved custom list.
    fn smart_duplicate(&self, model: Stored<UiModel>, state: UiState, id: &PlaylistId);

    /// Ask the delete band to confirm removing a saved custom list.
    fn smart_request_delete(&self, model: Stored<UiModel>, state: UiState, id: &PlaylistId);
}
