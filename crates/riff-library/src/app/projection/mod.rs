//! Bounded Session Projections over Application Store query results.
//!
//! A Session Projection is a bounded in-memory view of store query results
//! used while rendering the UI; it is never authoritative (ADR 0002). Each
//! projection caches a total count plus only the currently visible row
//! windows (`LIMIT`/`OFFSET` ranges) until invalidated by the session-local
//! Store generation counter, which bumps after every committed mutation.
//! Stale reads are possible only between a committed write and the next
//! refresh, which generation invalidation makes explicit.
//!
//! One file per projection: each owns its
//! [`GenerationCache`](crate::app::store::GenerationCache) instances and
//! the staleness contract its views ride on, so understanding one view's
//! caching contract means reading one small file. The module name is the
//! seam — everything re-exported here keeps the historical
//! `app::projection::` import paths.

mod browsing;
mod counts;
mod custom_list;
mod duplicates;
mod flagged_list;
mod folders;
mod genres;
mod hits;
mod playlists;
mod smart;
mod windowed_list;

pub use browsing::BrowsingProjection;
pub use counts::CountsProjection;
pub use custom_list::{AnchorReaders, CustomListDegraded, CustomListKey, CustomPlaylistProjection};
pub use duplicates::{
    DEFAULT_ALGORITHM_VERSION, DuplicateCopyView, DuplicateCoverage, DuplicateFailureView,
    DuplicateGroupView, DuplicateProjection, DuplicateScope, DuplicateScopedView,
    DuplicateSnapshot,
};
pub use flagged_list::{FlaggedListProjection, FlaggedProjectionKey};
pub use folders::FolderProjection;
pub use genres::GenreProjection;
pub use hits::HitProjection;
pub use playlists::{PlaylistEntryRow, PlaylistProjection, PlaylistView};
pub use smart::SmartPlaylistsProjection;
pub use windowed_list::{
    BrowseList, BrowseProjectionKey, HitListProjection, ProjectionKey, TrackListProjection,
    WindowedListProjection,
};
