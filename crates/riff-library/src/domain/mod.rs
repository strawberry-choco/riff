//! Library domain types re-exported from riff-persistence.

pub mod load;
pub mod path_identity;
pub use riff_persistence::path_identity::PathIdentityPolicy;
pub use riff_persistence::playlist::{Playlist, PlaylistId};
pub use riff_persistence::store::{
    LOST_GEMS_THRESHOLD, LibraryMutationStore, LibraryQueryStore, PlaylistEntry, PlaylistStore,
    RuleTree, ScalarSettings, Settings, StoreChanged, StoreGeneration, WatchState,
};
pub use riff_persistence::track::{
    Album, Artist, CoverSource, GenreCount, SmartPlaylistKind, Track, TrackId, TrackMetadata,
};

pub mod volume;

pub use volume::{
    ObservedVolume, VolumeChangeEvent, VolumeIdentity, VolumeIdentitySource, VolumeKind,
    VolumeSnapshot,
};

/// Repeat mode for the queue.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RepeatMode {
    #[default]
    None,
    All,
    One,
}
