//! The row-verb and Track-menu intent vocabulary: what a track row's press,
//! key activation and context-menu items ask for, as typed values the shell,
//! the screens and the bridge dispatch through.
//!
//! The enums live here rather than in the shell or the screens so the one
//! vocabulary every surface speaks is a leaf type of the frontend: the shell
//! matches on it, the screens match on it, and the bridge's effect registry
//! answers it — none of them names the others to do so.

use std::path::PathBuf;

use riff_backend::domain::{PlaylistId, TrackId};

/// What a focused row's key asks for. Every listing resolves the row through
/// the same read its pointer press takes, so the verbs and the selection can
/// never name different rows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RowVerb {
    /// Enter or Space: the row's press.
    Activate,
    /// Play the row's track now.
    Play,
    /// Put the row's track next.
    PlayNext,
    /// Append the row's track to the queue.
    AddToQueue,
    /// Shift+F10: select the row, then open its context menu.
    Menu,
    /// F: toggle the focused track's favorite flag.
    Favorite,
    /// Move a playlist entry up one position.
    ReorderUp,
    /// Move a playlist entry down one position.
    ReorderDown,
    /// Delete: remove the focused entry.
    Remove,
}

/// One Track-menu item's effect, as a typed intent.
///
/// The menu renders the items (labels, order and shortcut labels are the
/// components crate's); choosing one hands this intent to the effect registry
/// the app composition installed, which calls the one function that owns the
/// effect. The registry is what keeps the bridge tree from naming the View
/// surfaces and the platform adapters the effects live in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrackMenuIntent {
    /// Play the track now.
    Play(TrackId),
    /// Put the track next.
    PlayNext(TrackId),
    /// Append the track to the queue.
    AddToQueue(TrackId),
    /// Set the track's favorite flag to `favorite`.
    SetFavorite { track: TrackId, favorite: bool },
    /// Remove the track from the playlist it is an entry of.
    RemoveFromPlaylist {
        playlist: PlaylistId,
        track: TrackId,
    },
    /// Move the playlist entry at `from` up one position.
    ReorderUp { playlist: PlaylistId, from: usize },
    /// Move the playlist entry at `from` down one position.
    ReorderDown { playlist: PlaylistId, from: usize },
    /// Open the Inline Tag Editor on the track.
    EditTags(TrackId),
    /// Measure `ReplayGain` for the track.
    MeasureReplayGain(TrackId),
    /// Submit one targeted Fidelity analysis.
    AnalyzeFidelity(TrackId),
    /// Open the Fidelity pane on the track.
    InspectFidelity(TrackId),
    /// Reveal the track's file in the system file manager.
    RevealInFolder(TrackId),
    /// Move the armed duplicate copies to the platform Trash, then remove
    /// exactly the trashed Tracks from the Library.
    TrashTracks(Vec<(TrackId, PathBuf)>),
    /// Open the system folder picker.
    PickFolders,
}

/// A platform effect a View surface asks for by name: the file manager and
/// the library-path acceptance live in the platform adapters, and a surface
/// must not name them.
///
/// The vocabulary is a leaf type of the frontend: the screens speak it, the
/// bridge's effect registry answers it, and the app composition's handler
/// calls the platform adapter that owns the effect.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PlatformIntent {
    /// Show the file at this path selected in the system file manager.
    RevealPath(PathBuf),
    /// Register this directory as a library root. The platform's acceptance
    /// rule owns the judgment — the existence check, the canonical form, the
    /// dedupe and the report — and the settings surface asks for it by path.
    AddLibraryPath(PathBuf),
    /// Open the system folder picker for this Library Path's Locate action.
    /// The platform adapter runs the dialog and applies the chosen folder
    /// through the Locate rule; a cancelled dialog leaves everything as it was.
    PickLocateFolder {
        /// The Library Path record id the Locate action addresses.
        id: String,
        /// The record's display label for the dialog title.
        label: String,
    },
}

/// The effect registry's dispatch key for a queue-row verb: the upcoming
/// window position the row addresses and what the key asks for.
///
/// The queue is its own segment (the pinned current row takes no verb but the
/// favorite flip), so its verbs are addressed by position, not by a Track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueRowIntent {
    /// Play the upcoming row now.
    Play(usize),
    /// Move the upcoming row to play next.
    Promote(usize),
    /// Remove the upcoming row.
    Remove(usize),
    /// Clear every upcoming row.
    Clear,
}
