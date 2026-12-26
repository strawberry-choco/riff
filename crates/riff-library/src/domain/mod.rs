//! Library domain types re-exported from riff-persistence.

pub mod path_identity;
pub use riff_persistence::playlist::{Playlist, PlaylistId};
pub use riff_persistence::store::{
    LOST_GEMS_THRESHOLD, LibraryMutationStore, LibraryQueryStore, PlaylistEntry, PlaylistStore,
    RuleTree, ScalarSettings, Settings, StoreChanged, StoreGeneration, WatchState,
};
pub use riff_persistence::track::{
    Album, Artist, CoverSource, GenreCount, SmartPlaylistKind, Track, TrackId, TrackMetadata,
};

/// Repeat mode for the queue.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RepeatMode {
    #[default]
    None,
    All,
    One,
}
