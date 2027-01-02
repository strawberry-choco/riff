//! Re-exports of the Application Store contract from riff-persistence.

pub use riff_persistence::errors::StoreError;
pub use riff_persistence::fingerprint::{
    DuplicateEdge, FingerprintMetadata, FingerprintMutationStore, FingerprintQueryStore,
    FingerprintRecord, FingerprintStatus, FingerprintWrite, StoreMaintenance, StoredFingerprint,
    VacuumBytes,
};
pub use riff_persistence::store::{
    FullScanSummary, GenerationCache, LOST_GEMS_THRESHOLD, LibraryCounts, LibraryMutationStore,
    LibraryQueryStore, ListingAnchor, ListingWindow, Page, PlaylistEntry, PlaylistStore, RuleTree,
    ScalarSettings, Settings, SmartPlaylistTree, SortDirection, StoreChanged, StoreGeneration,
    TagEditCommit, TrackListOrder, UnreadableRule,
};
