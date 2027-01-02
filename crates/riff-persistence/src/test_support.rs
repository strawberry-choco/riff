//! Shared [`LibraryQueryStore`], [`LibraryMutationStore`],
//! [`FingerprintQueryStore`], [`FingerprintMutationStore`],
//! [`StoreMaintenance`], and [`ThumbnailCache`] test doubles for the
//! cross-crate suites: [`StubLibraryQueryStore`] and
//! [`StubLibraryMutationStore`] (whose failure modes are a configuration, not
//! a second type), [`StubFingerprintQueryStore`],
//! [`StubFingerprintMutationStore`], [`StubStoreMaintenance`], and
//! [`StubThumbnailCache`].
//!
//! Every double implements the whole port so a suite that needs "a seam that
//! answers", "a seam that fails", or "a seam that writes nothing" never
//! re-implements thirty no-op methods per mock. They are test-only by
//! convention — nothing in production constructs one. Beside the doubles sit
//! the shared-ownership forwarding implementations for the ports a deleted
//! shared-handle adapter served (the Library read and mutation ports, the
//! Playlists section port, and the fingerprint ports and maintenance), so a
//! suite that hands a double to the seam under test keeps a handle by cloning
//! the shared cell instead of re-spelling the port.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use crate::errors::StoreError;
use crate::fidelity::{FidelityStatus, FlaggedTrack, TrackFidelity};
use crate::fingerprint::{
    DuplicateEdge, FingerprintMetadata, FingerprintMutationStore, FingerprintQueryStore,
    FingerprintRecord, FingerprintStatus, FingerprintWrite, StoreMaintenance, StoredFingerprint,
    VacuumBytes,
};
use crate::playlist::{Playlist, PlaylistId};
use crate::store::{
    CustomSmartPlaylist, FidelityCoverage, FidelityStamp, FidelityStore, FullScanSummary,
    LibraryCounts, LibraryMutationStore, LibraryQueryStore, ListingWindow, Page, PlaylistEntry,
    PlaylistStore, RuleTree, SmartPlaylistTree, SortDirection, StoreGeneration, TagEditCommit,
    TrackListOrder,
};
use crate::tag_edit::{ReplayGainTags, TagEdit};
use crate::thumbnail::{EncodedThumbnail, ThumbnailBox, ThumbnailCache};
use crate::track::{
    Album, Artist, GenreCount, METADATA_VERSION, SmartPlaylistKind, Track, TrackId, TrackMetadata,
};

type Answer<T> = Result<T, StoreError>;

/// The `get_track` resolver a suite hands [`StubLibraryQueryStore::new`].
type TrackResolver = Box<dyn Fn(&TrackId) -> Option<Track> + Send + Sync>;

/// The `album_tracks` resolver a suite sets via
/// [`StubLibraryQueryStore::with_album_tracks`]; the default answers empty.
type AlbumResolver = Box<dyn Fn(&str, &str) -> Vec<Track> + Send + Sync>;

/// The `all_track_ids` resolver a suite sets via
/// [`StubLibraryQueryStore::with_all_track_ids`]; the default answers empty.
type AllIdsResolver = Box<dyn Fn() -> Vec<TrackId> + Send + Sync>;

/// The `track_ids_in_folder_tree` resolver a suite sets via
/// [`StubLibraryQueryStore::with_folder_tree_ids`]; the default answers empty.
type FolderTreeResolver = Box<dyn Fn(&Path) -> Vec<TrackId> + Send + Sync>;

/// A [`LibraryQueryStore`] that answers every read with the empty result —
/// the double for suites exercising logic indifferent to the library's
/// contents. `get_track` is the one read a suite varies, via [`Self::new`]'s
/// resolver; [`Self::empty`] answers `None`. A suite that also needs the
/// album-membership or flat-listing reads sets them via
/// [`Self::with_album_tracks`] / [`Self::with_all_track_ids`].
///
/// Failure is a knob too, in two distinct shapes: [`Self::failing`] fails
/// every read with the configured message, and
/// [`Self::with_failing_get_track`] fails only the `get_track` read — a
/// per-read failure is a configuration on the stub, not a second type.
pub struct StubLibraryQueryStore {
    failure: Option<String>,
    get_track_failure: Option<String>,
    get_track: TrackResolver,
    album_tracks: AlbumResolver,
    all_track_ids: AllIdsResolver,
    folder_tree_ids: FolderTreeResolver,
    /// The session Library generation the port answers: a fresh counter this
    /// double keeps, which nothing bumps unless the owning suite does.
    generation: StoreGeneration,
}

impl StubLibraryQueryStore {
    /// A stub whose `get_track` answers with `resolve`.
    pub fn new(resolve: impl Fn(&TrackId) -> Option<Track> + Send + Sync + 'static) -> Self {
        Self {
            failure: None,
            get_track_failure: None,
            get_track: Box::new(resolve),
            album_tracks: Box::new(|_, _| Vec::new()),
            all_track_ids: Box::new(Vec::new),
            folder_tree_ids: Box::new(|_| Vec::new()),
            generation: StoreGeneration::new(),
        }
    }

    /// A stub with the default `get_track` (`None` for every id).
    pub fn empty() -> Self {
        Self::new(|_| None)
    }

    /// A stub whose every read reports `message` — the double for suites whose
    /// UI under test must degrade gracefully over a dead store.
    pub fn failing(message: impl Into<String>) -> Self {
        Self {
            failure: Some(message.into()),
            ..Self::empty()
        }
    }

    /// Also fail only the `get_track` read, with `message` — the per-read
    /// failure knob beside [`Self::failing`]'s uniform one: a suite whose
    /// flow probes the store through `get_track` and reads nothing else
    /// states one line instead of a second type. Every other read keeps
    /// answering empty; when a uniform failure is also configured, it wins
    /// here too.
    #[must_use]
    pub fn with_failing_get_track(mut self, message: impl Into<String>) -> Self {
        self.get_track_failure = Some(message.into());
        self
    }

    /// Also answer `album_tracks` with `resolve`.
    #[must_use]
    pub fn with_album_tracks(
        mut self,
        resolve: impl Fn(&str, &str) -> Vec<Track> + Send + Sync + 'static,
    ) -> Self {
        self.album_tracks = Box::new(resolve);
        self
    }

    /// Also answer `all_track_ids` with `resolve`.
    #[must_use]
    pub fn with_all_track_ids(
        mut self,
        resolve: impl Fn() -> Vec<TrackId> + Send + Sync + 'static,
    ) -> Self {
        self.all_track_ids = Box::new(resolve);
        self
    }

    /// Also answer `track_ids_in_folder_tree` with `resolve` (the stub does
    /// not apply folder membership itself).
    #[must_use]
    pub fn with_folder_tree_ids(
        mut self,
        resolve: impl Fn(&Path) -> Vec<TrackId> + Send + Sync + 'static,
    ) -> Self {
        self.folder_tree_ids = Box::new(resolve);
        self
    }

    /// One read against this stub: the uniform failure when one is configured,
    /// otherwise the stub's own answer.
    fn answer<T>(&self, ok: impl FnOnce() -> Answer<T>) -> Answer<T> {
        match &self.failure {
            Some(message) => Err(StoreError::InvalidOperation(message.clone())),
            None => ok(),
        }
    }
}

impl Default for StubLibraryQueryStore {
    fn default() -> Self {
        Self::empty()
    }
}

impl LibraryQueryStore for StubLibraryQueryStore {
    /// The stub's own session Library generation — fresh, and bumped by
    /// nothing unless the owning suite bumps the handle it read through the
    /// port. Never failed: a wiring read has no failure mode to degrade to.
    fn library_generation(&self) -> StoreGeneration {
        self.generation.clone()
    }

    fn get_track(&self, id: &TrackId) -> Answer<Option<Track>> {
        self.answer(|| match &self.get_track_failure {
            Some(message) => Err(StoreError::InvalidOperation(message.clone())),
            None => Ok((self.get_track)(id)),
        })
    }

    fn metadata_version(&self) -> Answer<u32> {
        self.answer(|| Ok(METADATA_VERSION))
    }

    fn tracks_anchor_page(
        &self,
        _order: TrackListOrder,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Page<Track>> {
        self.answer(|| Ok(Page::new(0, Vec::new())))
    }

    fn tracks_keys_page(
        &self,
        _order: TrackListOrder,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Vec<TrackId>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn library_counts(&self) -> Answer<LibraryCounts> {
        self.answer(|| Ok(LibraryCounts::default()))
    }

    fn smart_list_counts(&self) -> Answer<Vec<(SmartPlaylistKind, usize)>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn all_track_ids(&self) -> Answer<Vec<TrackId>> {
        self.answer(|| Ok((self.all_track_ids)()))
    }

    fn search_anchor_page(
        &self,
        _query: &str,
        _order: TrackListOrder,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Page<Track>> {
        self.answer(|| Ok(Page::new(0, Vec::new())))
    }

    fn search_keys_page(
        &self,
        _query: &str,
        _order: TrackListOrder,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Vec<TrackId>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn custom_smart_playlist_anchor_page(
        &self,
        _tree: &RuleTree,
        _order: TrackListOrder,
        _needle: Option<&str>,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Page<Track>> {
        self.answer(|| Ok(Page::new(0, Vec::new())))
    }

    fn custom_smart_playlist_keys_page(
        &self,
        _tree: &RuleTree,
        _order: TrackListOrder,
        _needle: Option<&str>,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Vec<TrackId>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn all_artists(&self) -> Answer<Vec<Artist>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn artist_albums(&self, _artist: &str) -> Answer<Vec<Album>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn album_tracks(&self, album_artist: &str, album_title: &str) -> Answer<Vec<Track>> {
        self.answer(|| Ok((self.album_tracks)(album_artist, album_title)))
    }

    fn folder_has_audio(&self, _folder: &std::path::Path) -> Answer<bool> {
        self.answer(|| Ok(false))
    }

    fn folder_has_search_match(&self, _folder: &std::path::Path, _query: &str) -> Answer<bool> {
        self.answer(|| Ok(false))
    }

    fn track_ids_in_folder_tree(&self, folder: &std::path::Path) -> Answer<Vec<TrackId>> {
        self.answer(|| Ok((self.folder_tree_ids)(folder)))
    }

    fn tracks_in_folder(&self, _folder: &std::path::Path) -> Answer<Vec<Track>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn folder_track_count(&self, _folder: &std::path::Path) -> Answer<usize> {
        self.answer(|| Ok(0))
    }

    fn last_full_scan(&self) -> Answer<Option<FullScanSummary>> {
        self.answer(|| Ok(None))
    }

    fn subdirs_with_audio(&self, _folder: &std::path::Path) -> Answer<Vec<PathBuf>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn smart_playlist(&self, _kind: SmartPlaylistKind, _limit: usize) -> Answer<Vec<Track>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn genre_counts(&self) -> Answer<Vec<GenreCount>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn artists_in_genre(&self, _genre: &str) -> Answer<Vec<Artist>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn artist_albums_in_genre(&self, _artist: &str, _genre: &str) -> Answer<Vec<Album>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn album_tracks_in_genre(
        &self,
        _album_artist: &str,
        _album_title: &str,
        _genre: &str,
    ) -> Answer<Vec<Track>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn hit_albums_anchor_page(
        &self,
        _query: &str,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Page<Album>> {
        self.answer(|| Ok(Page::new(0, Vec::new())))
    }

    fn hit_albums_keys_page(
        &self,
        _query: &str,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Vec<String>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn hit_artists_anchor_page(
        &self,
        _query: &str,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Page<Artist>> {
        self.answer(|| Ok(Page::new(0, Vec::new())))
    }

    fn hit_artists_keys_page(
        &self,
        _query: &str,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Vec<String>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn album_hit_tracks(
        &self,
        _album_artist: &str,
        _album_title: &str,
        _query: &str,
    ) -> Answer<Vec<Track>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn album_is_name_hit(
        &self,
        _album_artist: &str,
        _album_title: &str,
        _query: &str,
    ) -> Answer<bool> {
        self.answer(|| Ok(false))
    }

    fn artist_is_name_hit(&self, _artist: &str, _query: &str) -> Answer<bool> {
        self.answer(|| Ok(false))
    }

    fn hit_albums_in_genre(&self, _genre: &str, _query: &str) -> Answer<Vec<Album>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn hit_artists_in_genre(&self, _genre: &str, _query: &str) -> Answer<Vec<Artist>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn album_hit_tracks_in_genre(
        &self,
        _album_artist: &str,
        _album_title: &str,
        _genre: &str,
        _query: &str,
    ) -> Answer<Vec<Track>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn hit_genre_counts(&self, _query: &str) -> Answer<Vec<GenreCount>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn artists_anchor_page(
        &self,
        _direction: SortDirection,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Page<Artist>> {
        self.answer(|| Ok(Page::new(0, Vec::new())))
    }

    fn artists_keys_page(
        &self,
        _direction: SortDirection,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Vec<String>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn albums_anchor_page(
        &self,
        _direction: SortDirection,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Page<Album>> {
        self.answer(|| Ok(Page::new(0, Vec::new())))
    }

    fn albums_keys_page(
        &self,
        _direction: SortDirection,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Vec<String>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn genres_anchor_page(
        &self,
        _direction: SortDirection,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Page<GenreCount>> {
        self.answer(|| Ok(Page::new(0, Vec::new())))
    }

    fn genres_keys_page(
        &self,
        _direction: SortDirection,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Vec<String>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn artists_in_genre_anchor_page(
        &self,
        _genre: &str,
        _direction: SortDirection,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Page<Artist>> {
        self.answer(|| Ok(Page::new(0, Vec::new())))
    }

    fn artists_in_genre_keys_page(
        &self,
        _genre: &str,
        _direction: SortDirection,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Vec<String>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn artist_albums_in_genre_anchor_page(
        &self,
        _artist: &str,
        _genre: &str,
        _direction: SortDirection,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Page<Album>> {
        self.answer(|| Ok(Page::new(0, Vec::new())))
    }

    fn artist_albums_in_genre_keys_page(
        &self,
        _artist: &str,
        _genre: &str,
        _direction: SortDirection,
        _window: ListingWindow,
        _limit: usize,
    ) -> Answer<Vec<String>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn picker_texts(&self, _field_id: &str, _limit: usize) -> Answer<Vec<String>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn picker_numbers(&self, _field_id: &str, _limit: usize) -> Answer<Vec<i64>> {
        self.answer(|| Ok(Vec::new()))
    }

    fn smart_playlist_tree(&self, _id: &PlaylistId) -> Answer<Option<SmartPlaylistTree>> {
        self.answer(|| Ok(None))
    }

    fn custom_smart_playlists(&self) -> Answer<Vec<CustomSmartPlaylist>> {
        self.answer(|| Ok(Vec::new()))
    }
}

/// A [`LibraryMutationStore`] whose every write is a no-op — the double for
/// suites exercising logic that writes nothing, or whose write behavior the
/// suite owns itself and reports through its own recording.
///
/// One write carries a failure knob: [`Self::with_failing_scan_batches`]
/// fails the scan-batch commit with the configured message — the double for
/// a suite exercising the scan flow's broken-store path. A suite that needs
/// a write to record composes it: hold this stub beside the recording state
/// and delegate every method to it except the one write the suite actually
/// exercises, so the other no-op bodies are never re-implemented per mock.
#[derive(Default)]
pub struct StubLibraryMutationStore {
    /// When set, `apply_scan_batch` fails with this message; every other
    /// write stays a no-op.
    scan_batch_failure: Option<String>,
}

impl StubLibraryMutationStore {
    /// A stub whose scan-batch commit fails with `message` and whose every
    /// other write stays a no-op — the double for suites exercising the scan
    /// flow's broken-store path. A failing write is a configuration on the
    /// stub, not a second type.
    #[must_use]
    pub fn with_failing_scan_batches(mut self, message: impl Into<String>) -> Self {
        self.scan_batch_failure = Some(message.into());
        self
    }
}

impl LibraryMutationStore for StubLibraryMutationStore {
    fn apply_scan_batch(&mut self, _tracks: &[Track]) -> Result<usize, StoreError> {
        match &self.scan_batch_failure {
            Some(message) => Err(StoreError::InvalidOperation(message.clone())),
            None => Ok(0),
        }
    }

    fn record_track_played(
        &mut self,
        _id: &TrackId,
        _played_at: SystemTime,
    ) -> Result<bool, StoreError> {
        Ok(false)
    }

    fn set_track_favorite(&mut self, _id: &TrackId, _favorite: bool) -> Result<bool, StoreError> {
        Ok(false)
    }

    fn apply_tag_edit(
        &mut self,
        _id: &TrackId,
        _edit: &TagEdit,
        _replaygain: &ReplayGainTags,
    ) -> Result<TagEditCommit, StoreError> {
        Ok(TagEditCommit::Unchanged)
    }

    fn apply_replaygain_batch(&mut self, _tracks: &[Track]) -> Result<usize, StoreError> {
        Ok(0)
    }

    fn recompute_track_path_keys(
        &mut self,
        _policy: crate::path_identity::PathIdentityPolicy,
    ) -> Result<usize, StoreError> {
        Ok(0)
    }

    fn rebuild_track_path_keys(&mut self) -> Result<usize, StoreError> {
        Ok(0)
    }

    fn remove_library_path(&mut self, _root: &std::path::Path) -> Result<usize, StoreError> {
        Ok(0)
    }

    fn clear_library(&mut self) -> Result<usize, StoreError> {
        Ok(0)
    }

    fn record_full_scan_completed(&mut self, _summary: FullScanSummary) -> Result<(), StoreError> {
        Ok(())
    }

    fn stamp_metadata_version(&mut self, _version: u32) -> Result<(), StoreError> {
        Ok(())
    }

    // The Custom Smart Playlist writes answer the same way every other write
    // here does: nothing is stored, so nothing moved. The id a save "returns" is
    // inert for that reason — a suite that has to observe a save composes its own
    // recording double rather than reading meaning out of this one.
    fn save_smart_playlist(
        &mut self,
        _id: Option<&PlaylistId>,
        _name: &str,
        _tree: &SmartPlaylistTree,
    ) -> Result<PlaylistId, StoreError> {
        Ok(PlaylistId(String::new()))
    }

    fn rename_smart_playlist(
        &mut self,
        _id: &PlaylistId,
        _new_name: &str,
    ) -> Result<bool, StoreError> {
        Ok(false)
    }

    fn delete_smart_playlist(&mut self, _id: &PlaylistId) -> Result<bool, StoreError> {
        Ok(false)
    }

    fn duplicate_smart_playlist(
        &mut self,
        _id: &PlaylistId,
    ) -> Result<Option<PlaylistId>, StoreError> {
        Ok(None)
    }
}

/// A [`ThumbnailCache`] that is always empty — `load` misses, `store`
/// succeeds without storing, `clear` succeeds — the double for suites that
/// need the port to hold nothing and answer nothing. Its one constructor-side
/// consumer is the frontend's test twin, which builds the App Runtime bundle
/// over mock ports and must fill the one bundle member the app itself never
/// holds (in production the cache lives behind the Cover Service, so no
/// session and no UI code reads it); a suite that has to observe the cache
/// composes its own recording double rather than reading meaning out of this
/// one.
#[derive(Default)]
pub struct StubThumbnailCache;

impl ThumbnailCache for StubThumbnailCache {
    fn load(&self, _source: &Path, _box_: ThumbnailBox) -> Option<EncodedThumbnail> {
        None
    }

    fn store(
        &self,
        _source: &Path,
        _box_: ThumbnailBox,
        _thumbnail: &EncodedThumbnail,
    ) -> Result<(), StoreError> {
        Ok(())
    }

    fn clear(&self) -> Result<(), StoreError> {
        Ok(())
    }
}

/// A [`FingerprintQueryStore`] that answers from an in-memory snapshot: the
/// metadata rows a suite supplies, the compressed BLOBs keyed by path, and the
/// verified edges. An empty stub answers nothing.
///
/// Its generation is a fresh shared counter; a suite that needs to move it
/// bumps the handle [`FingerprintQueryStore::fingerprint_generation`] returned.
#[derive(Default)]
pub struct StubFingerprintQueryStore {
    metadata: Vec<FingerprintMetadata>,
    blobs: HashMap<TrackId, Vec<u8>>,
    edges: Vec<DuplicateEdge>,
    generation: StoreGeneration,
    /// Number of `fingerprint_record` (BLOB-bearing point) reads served.
    blob_reads: Arc<std::sync::atomic::AtomicUsize>,
    /// Number of `ready_fingerprints` (BLOB-bearing page) reads served.
    page_reads: Arc<std::sync::atomic::AtomicUsize>,
}

impl StubFingerprintQueryStore {
    /// The empty snapshot: no metadata, no BLOBs, no edges.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Answer metadata reads from `metadata`.
    #[must_use]
    pub fn with_metadata(mut self, metadata: Vec<FingerprintMetadata>) -> Self {
        self.metadata = metadata;
        self
    }

    /// Give `path`'s ready row this compressed BLOB for record and streaming
    /// reads.
    #[must_use]
    pub fn with_blob(mut self, path: TrackId, blob: Vec<u8>) -> Self {
        self.blobs.insert(path, blob);
        self
    }

    /// Answer [`FingerprintQueryStore::duplicate_edges`] from `edges`,
    /// filtered exactly like the adapter (both endpoints ready and matched).
    #[must_use]
    pub fn with_edges(mut self, edges: Vec<DuplicateEdge>) -> Self {
        self.edges = edges;
        self
    }

    /// A counter of BLOB-bearing reads (`fingerprint_record` plus
    /// `ready_fingerprints` pages) served by this store and every clone of
    /// its counter — proving a read path never loads a fingerprint payload.
    #[must_use]
    pub fn blob_reads(&self) -> Arc<std::sync::atomic::AtomicUsize> {
        Arc::clone(&self.blob_reads)
    }
}

impl FingerprintQueryStore for StubFingerprintQueryStore {
    fn fingerprint_generation(&self) -> StoreGeneration {
        self.generation.clone()
    }

    fn fingerprint_record(&self, path: &TrackId) -> Answer<Option<FingerprintRecord>> {
        self.blob_reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let Some(metadata) = self.metadata.iter().find(|row| &row.path == path) else {
            return Ok(None);
        };
        Ok(Some(FingerprintRecord {
            path: metadata.path.clone(),
            algorithm_version: metadata.algorithm_version,
            duration_nanos: metadata.duration_nanos,
            source_len: metadata.source_len,
            source_mtime_nanos: metadata.source_mtime_nanos,
            status: metadata.status,
            fingerprint: self.blobs.get(path).cloned(),
            error: metadata.error.clone(),
            matched: metadata.matched,
            computed_at_nanos: metadata.computed_at_nanos,
        }))
    }

    fn fingerprint_metadata(&self, path: &TrackId) -> Answer<Option<FingerprintMetadata>> {
        Ok(self.metadata.iter().find(|row| &row.path == path).cloned())
    }

    fn all_fingerprint_metadata(&self) -> Answer<Vec<FingerprintMetadata>> {
        let mut rows = self.metadata.clone();
        rows.sort_by(|a, b| a.path.0.cmp(&b.path.0));
        Ok(rows)
    }

    fn fingerprint_metadata_under(&self, root: &Path) -> Answer<Vec<FingerprintMetadata>> {
        let mut rows: Vec<FingerprintMetadata> = self
            .metadata
            .iter()
            .filter(|row| Path::new(&row.path.0).starts_with(root))
            .cloned()
            .collect();
        rows.sort_by(|a, b| a.path.0.cmp(&b.path.0));
        Ok(rows)
    }

    fn ready_fingerprints(
        &self,
        algorithm_version: u32,
        after: Option<&TrackId>,
        limit: usize,
    ) -> Answer<Vec<StoredFingerprint>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        self.page_reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut rows = self.metadata.clone();
        rows.sort_by(|a, b| a.path.0.cmp(&b.path.0));
        Ok(rows
            .into_iter()
            .filter(|row| {
                row.status == FingerprintStatus::Ready && row.algorithm_version == algorithm_version
            })
            .filter(|row| after.is_none_or(|cursor| row.path.0.as_str() > cursor.0.as_str()))
            .filter_map(|row| {
                self.blobs.get(&row.path).map(|blob| StoredFingerprint {
                    duration_nanos: row.duration_nanos,
                    path: row.path,
                    fingerprint: blob.clone(),
                })
            })
            .take(limit)
            .collect())
    }

    fn duplicate_edges(&self) -> Answer<Vec<DuplicateEdge>> {
        let verified = |path: &TrackId| {
            self.metadata.iter().any(|row| {
                &row.path == path && row.matched && row.status == FingerprintStatus::Ready
            })
        };
        let mut edges: Vec<DuplicateEdge> = self
            .edges
            .iter()
            .filter(|edge| verified(&edge.track_a) && verified(&edge.track_b))
            .cloned()
            .collect();
        edges.sort_by(|a, b| {
            (a.track_a.0.as_str(), a.track_b.0.as_str())
                .cmp(&(b.track_a.0.as_str(), b.track_b.0.as_str()))
        });
        Ok(edges)
    }
}

/// The flagged predicate over typed rows, the store adapter's
/// `FLAGGED_PREDICATE_SQL` in Rust form: a Passport row is flagged when it
/// carries a Finding or its analysis failed. The coverage stub and the stub
/// `flagged_page` both read it, so the stub's count and rows agree the way
/// the store's do.
fn is_flagged(row: &TrackFidelity) -> bool {
    row.finding_mask != 0 || row.status == FidelityStatus::Failed
}

/// The coverage of a Passport row map at one analysis version: rows at every
/// other version count as unanalyzed, and `total` counts every stored row.
/// `flagged` counts current-version rows with a non-zero finding mask or a
/// failed analysis, so a failed row counts in both `failed` and `flagged`.
pub fn fidelity_coverage_of<S: std::hash::BuildHasher>(
    rows: &HashMap<TrackId, TrackFidelity, S>,
    analysis_version: u32,
) -> FidelityCoverage {
    let mut coverage = FidelityCoverage {
        total: rows.len(),
        ..FidelityCoverage::default()
    };
    for row in rows.values() {
        if row.analysis_version != analysis_version {
            continue;
        }
        match row.status {
            FidelityStatus::Ready => coverage.ready += 1,
            FidelityStatus::Silent => coverage.silent += 1,
            FidelityStatus::Failed => coverage.failed += 1,
        }
        if is_flagged(row) {
            coverage.flagged += 1;
        }
    }
    coverage.unanalyzed = coverage.total - coverage.ready - coverage.silent - coverage.failed;
    coverage
}

/// The fresh stamps of a Passport row map at one analysis version, keyed by
/// Track path; rows at every other version are excluded.
pub fn fidelity_stamps_of<S: std::hash::BuildHasher>(
    rows: &HashMap<TrackId, TrackFidelity, S>,
    analysis_version: u32,
) -> HashMap<TrackId, FidelityStamp> {
    rows.values()
        .filter(|row| row.analysis_version == analysis_version)
        .map(|row| {
            (
                row.path.clone(),
                FidelityStamp {
                    analysis_version: row.analysis_version,
                    source_len: row.source_len,
                    source_mtime_nanos: row.source_mtime_nanos,
                },
            )
        })
        .collect()
}

/// One keyset window of `rows` (already in listing order): the rows after an
/// anchor, the rows before one returned in listing order, or the listing
/// start, capped by `limit`. The stub's slice in Rust form of the adapter's
/// keyset predicate — strict inequality on the anchor's tiebreak identity.
/// `key` reads a row's tiebreak identity (its path).
fn flagged_window<T: Clone>(
    rows: &[T],
    window: ListingWindow,
    limit: usize,
    key: impl Fn(&T) -> &str,
) -> Vec<T> {
    let start = match window {
        ListingWindow::Start => 0,
        ListingWindow::After(anchor) => rows
            .iter()
            .position(|row| key(row) > anchor.id.as_str())
            .unwrap_or(rows.len()),
        ListingWindow::Before(anchor) => {
            let end = rows
                .iter()
                .position(|row| key(row) >= anchor.id.as_str())
                .unwrap_or(rows.len());
            let begin = end.saturating_sub(limit);
            return rows[begin..end].to_vec();
        }
    };
    let end = start.saturating_add(limit).min(rows.len());
    rows[start..end].to_vec()
}

/// The [`FlaggedTrack`] a stub flagged page serves for one stored Passport:
/// the stub's minimal Track for the row's path plus the Passport's own
/// summary fields, so stub and store adapters agree on the row shape.
#[must_use]
pub fn minimal_flagged_entry(row: &TrackFidelity) -> FlaggedTrack {
    FlaggedTrack {
        track: minimal_flagged_track(&row.path),
        status: row.status,
        error: row.error.clone(),
        finding_mask: row.finding_mask,
    }
}

/// The minimal Track a stub flagged page serves: the stub stores only
/// Passport rows, no Track metadata, so a page row is the Track shape a scan
/// of that path would produce — default metadata, no audio format facts.
#[must_use]
pub fn minimal_flagged_track(path: &TrackId) -> Track {
    Track::fresh_scan(
        path.clone(),
        PathBuf::from(path.0.as_str()),
        TrackMetadata::default(),
        None,
        None,
        None,
        None,
    )
}

/// A [`FidelityStore`] backed by an in-memory Passport row map and a fresh
/// shared fidelity generation. Suites that only wire `SessionViews` use the
/// empty stub; `with_row` seeds a stored Passport, and `upsert_fidelity_batch`
/// replaces rows and bumps the generation exactly as a committed batch does.
///
/// The failure knobs stand a suite's reads up: a shell probe can fail the
/// flagged page (the projection keeps its last good window) or every read
/// (a fresh view holds the read-error state), then recover, exactly as a
/// store that stops answering mid-session does.
#[derive(Clone, Default)]
pub struct StubFidelityStore {
    rows: Arc<Mutex<HashMap<TrackId, TrackFidelity>>>,
    generation: StoreGeneration,
    /// When set, every read this port serves fails. `flagged_page_failing`
    /// gates the page read alone, so a probe can fail one listing's rows
    /// while its coverage count keeps answering.
    all_reads_failing: Arc<AtomicBool>,
    flagged_page_failing: Arc<AtomicBool>,
}

impl StubFidelityStore {
    /// The empty stub: no Track has a stored Passport.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Seed `row` as the stored Passport for its Track.
    #[must_use]
    pub fn with_row(self, row: TrackFidelity) -> Self {
        self.rows.lock().unwrap().insert(row.path.clone(), row);
        self
    }

    /// Seed one row and bump the generation exactly as a committed batch
    /// does, for probes that show a row landing.
    pub fn store(&self, row: TrackFidelity) {
        self.rows.lock().unwrap().insert(row.path.clone(), row);
        self.generation.bump();
    }

    /// The current generation, for a probe moving a revision signal.
    pub fn revision(&self) -> u64 {
        self.generation.current()
    }

    /// The stored row for a Track path, if any.
    pub fn row(&self, path: &str) -> Option<TrackFidelity> {
        self.rows
            .lock()
            .unwrap()
            .get(&TrackId(path.to_string()))
            .cloned()
    }

    /// Drop the stored Passport row for a Track path, as the Application
    /// Store's cascading `remove_library_path` would. No fidelity bump: the
    /// removal's generation move is the Library one, which the mutating
    /// suite fires beside this call.
    pub fn remove_row(&self, path: &TrackId) {
        self.rows.lock().unwrap().remove(path);
    }

    /// Fail or recover every read this port serves.
    pub fn set_all_reads_failing(&self, failing: bool) {
        self.all_reads_failing.store(failing, Ordering::Relaxed);
    }

    /// Fail or recover the flagged page read alone.
    pub fn set_flagged_page_failing(&self, failing: bool) {
        self.flagged_page_failing.store(failing, Ordering::Relaxed);
    }

    /// The flagged-page failure knobs shared by both flagged reads: a failing
    /// store fails the window read and the key-page read alike, as one read
    /// path.
    fn check_flagged_page_failing(&self) -> Answer<()> {
        if self.all_reads_failing.load(Ordering::Relaxed)
            || self.flagged_page_failing.load(Ordering::Relaxed)
        {
            return Err(StoreError::InvalidOperation(
                "flagged page boom".to_string(),
            ));
        }
        Ok(())
    }

    /// Bump the fidelity generation, as a committed batch does.
    pub fn bump(&self) {
        self.generation.bump();
    }
}

impl FidelityStore for StubFidelityStore {
    fn upsert_fidelity_batch(&self, rows: &[TrackFidelity]) -> Answer<()> {
        if rows.is_empty() || self.all_reads_failing.load(Ordering::Relaxed) {
            return Ok(());
        }
        let mut stored = self.rows.lock().unwrap();
        for row in rows {
            stored.insert(row.path.clone(), row.clone());
        }
        drop(stored);
        self.generation.bump();
        Ok(())
    }

    fn track_fidelity(&self, id: &TrackId) -> Answer<Option<TrackFidelity>> {
        if self.all_reads_failing.load(Ordering::Relaxed) {
            return Err(StoreError::InvalidOperation("store boom".to_string()));
        }
        Ok(self.rows.lock().unwrap().get(id).cloned())
    }

    fn fidelity_coverage(&self, analysis_version: u32) -> Answer<FidelityCoverage> {
        if self.all_reads_failing.load(Ordering::Relaxed) {
            return Err(StoreError::InvalidOperation("store boom".to_string()));
        }
        Ok(fidelity_coverage_of(
            &self.rows.lock().unwrap(),
            analysis_version,
        ))
    }

    fn fidelity_stamps(&self, analysis_version: u32) -> Answer<HashMap<TrackId, FidelityStamp>> {
        if self.all_reads_failing.load(Ordering::Relaxed) {
            return Err(StoreError::InvalidOperation("store boom".to_string()));
        }
        Ok(fidelity_stamps_of(
            &self.rows.lock().unwrap(),
            analysis_version,
        ))
    }

    fn flagged_page(
        &self,
        analysis_version: u32,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Vec<FlaggedTrack>> {
        self.check_flagged_page_failing()?;
        let rows = self.rows.lock().unwrap();
        let mut flagged: Vec<FlaggedTrack> = rows
            .values()
            .filter(|row| row.analysis_version == analysis_version)
            .filter(|row| is_flagged(row))
            .map(minimal_flagged_entry)
            .collect();
        flagged.sort_by(|a, b| a.track.id.0.cmp(&b.track.id.0));
        Ok(flagged_window(&flagged, window, limit, |row| {
            row.track.id.0.as_str()
        }))
    }

    fn flagged_keys_page(
        &self,
        analysis_version: u32,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Vec<String>> {
        self.check_flagged_page_failing()?;
        let rows = self.rows.lock().unwrap();
        let mut flagged: Vec<String> = rows
            .values()
            .filter(|row| row.analysis_version == analysis_version)
            .filter(|row| is_flagged(row))
            .map(|row| row.path.0.clone())
            .collect();
        flagged.sort();
        Ok(flagged_window(&flagged, window, limit, String::as_str))
    }
    fn fidelity_generation(&self) -> StoreGeneration {
        self.generation.clone()
    }
}

/// A [`FingerprintMutationStore`] that records nothing: every batch succeeds
/// and bumps its fresh fingerprint generation exactly as the adapter's commit
/// rule does. An empty call is a no-op and does not bump.
#[derive(Default)]
pub struct StubFingerprintMutationStore {
    generation: StoreGeneration,
}

impl StubFingerprintMutationStore {
    /// A fresh no-op mutation stub.
    pub fn new() -> Self {
        Self::default()
    }
}

impl FingerprintMutationStore for StubFingerprintMutationStore {
    fn apply_fingerprint_batch(&mut self, writes: &[FingerprintWrite]) -> Answer<usize> {
        if !writes.is_empty() {
            self.generation.bump();
        }
        Ok(writes.len())
    }

    fn apply_match_batch(
        &mut self,
        edges: &[DuplicateEdge],
        matched_paths: &[TrackId],
    ) -> Answer<usize> {
        if !edges.is_empty() || !matched_paths.is_empty() {
            self.generation.bump();
        }
        Ok(edges.len())
    }

    fn clear_under(&mut self, _root: &Path) -> Answer<usize> {
        Ok(0)
    }
}

/// A [`StoreMaintenance`] stub whose bounded vacuum reclaims nothing.
#[derive(Default)]
pub struct StubStoreMaintenance;

impl StoreMaintenance for StubStoreMaintenance {
    fn incremental_vacuum_pages(&mut self, _pages: u32) -> Answer<VacuumBytes> {
        Ok(VacuumBytes::default())
    }

    fn checkpoint_truncate(&mut self) -> Answer<()> {
        Ok(())
    }
}

// --- Shared-ownership forwarding implementations ------------------------------
//
// One forwarding implementation per port a deleted shared-handle adapter
// served. A test that hands a double to the seam under test loses ownership
// of it, so the seam takes the shared lock cell (boxed) and the test keeps
// the other `Arc` handle: assertions read the recordings and post-wire
// configuration mutates the canned data through the same cell the seam
// answers from. Every impl is generic over any implementor of its port
// behind a `std::sync::Mutex` cell shared by an `Arc`, and forwards every
// method at the port's own full width by locking and delegating.
//
// The distinction from the narrow-port ADR (ADR 0012,
// `docs/adr/0012-narrow-port-gets-a-real-adapter.md`): those are test-support
// forwarding implementations at the port's own width for shared ownership —
// they narrow nothing, no seam goes hypothetical, and no production path
// constructs one. ADR 0012 forbids the other thing: a production blanket
// impl that coerces a wide port into a narrow one and thereby erases a real
// seam. Declared here because the orphan rule pins an implementation of this
// crate's port for `std`'s `Arc<Mutex<T>>` to this crate — the forwarding
// knowledge dies when the port dies.

/// [`LibraryQueryStore`] for any query store behind a shared lock cell: the
/// seam under test owns one handle of the cell and the test keeps the other,
/// so the mock's recordings and canned answers stay reachable after the
/// hand-over. Forwards every method at the port's own full width by locking
/// and delegating — see the section comment above for the ADR 0012
/// distinction (test support; nothing narrowed, nothing hypothetical).
impl<T: LibraryQueryStore + ?Sized> LibraryQueryStore for Arc<Mutex<T>> {
    fn library_generation(&self) -> StoreGeneration {
        self.lock().unwrap().library_generation()
    }

    fn get_track(&self, id: &TrackId) -> Answer<Option<Track>> {
        self.lock().unwrap().get_track(id)
    }

    fn metadata_version(&self) -> Answer<u32> {
        self.lock().unwrap().metadata_version()
    }

    fn tracks_anchor_page(
        &self,
        order: TrackListOrder,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Page<Track>> {
        self.lock()
            .unwrap()
            .tracks_anchor_page(order, window, limit)
    }

    fn tracks_keys_page(
        &self,
        order: TrackListOrder,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Vec<TrackId>> {
        self.lock().unwrap().tracks_keys_page(order, window, limit)
    }

    fn library_counts(&self) -> Answer<LibraryCounts> {
        self.lock().unwrap().library_counts()
    }

    fn smart_list_counts(&self) -> Answer<Vec<(SmartPlaylistKind, usize)>> {
        self.lock().unwrap().smart_list_counts()
    }

    fn all_track_ids(&self) -> Answer<Vec<TrackId>> {
        self.lock().unwrap().all_track_ids()
    }

    fn search_anchor_page(
        &self,
        query: &str,
        order: TrackListOrder,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Page<Track>> {
        self.lock()
            .unwrap()
            .search_anchor_page(query, order, window, limit)
    }

    fn search_keys_page(
        &self,
        query: &str,
        order: TrackListOrder,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Vec<TrackId>> {
        self.lock()
            .unwrap()
            .search_keys_page(query, order, window, limit)
    }

    fn custom_smart_playlist_anchor_page(
        &self,
        tree: &RuleTree,
        order: TrackListOrder,
        needle: Option<&str>,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Page<Track>> {
        self.lock()
            .unwrap()
            .custom_smart_playlist_anchor_page(tree, order, needle, window, limit)
    }

    fn custom_smart_playlist_keys_page(
        &self,
        tree: &RuleTree,
        order: TrackListOrder,
        needle: Option<&str>,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Vec<TrackId>> {
        self.lock()
            .unwrap()
            .custom_smart_playlist_keys_page(tree, order, needle, window, limit)
    }

    fn all_artists(&self) -> Answer<Vec<Artist>> {
        self.lock().unwrap().all_artists()
    }

    fn artist_albums(&self, artist: &str) -> Answer<Vec<Album>> {
        self.lock().unwrap().artist_albums(artist)
    }

    fn album_tracks(&self, album_artist: &str, album_title: &str) -> Answer<Vec<Track>> {
        self.lock().unwrap().album_tracks(album_artist, album_title)
    }

    fn folder_has_audio(&self, folder: &Path) -> Answer<bool> {
        self.lock().unwrap().folder_has_audio(folder)
    }

    fn folder_has_search_match(&self, folder: &Path, query: &str) -> Answer<bool> {
        self.lock().unwrap().folder_has_search_match(folder, query)
    }

    fn track_ids_in_folder_tree(&self, folder: &Path) -> Answer<Vec<TrackId>> {
        self.lock().unwrap().track_ids_in_folder_tree(folder)
    }

    fn tracks_in_folder(&self, folder: &Path) -> Answer<Vec<Track>> {
        self.lock().unwrap().tracks_in_folder(folder)
    }

    fn folder_track_count(&self, folder: &Path) -> Answer<usize> {
        self.lock().unwrap().folder_track_count(folder)
    }

    fn last_full_scan(&self) -> Answer<Option<FullScanSummary>> {
        self.lock().unwrap().last_full_scan()
    }

    fn subdirs_with_audio(&self, folder: &Path) -> Answer<Vec<PathBuf>> {
        self.lock().unwrap().subdirs_with_audio(folder)
    }

    fn smart_playlist(&self, kind: SmartPlaylistKind, limit: usize) -> Answer<Vec<Track>> {
        self.lock().unwrap().smart_playlist(kind, limit)
    }

    fn genre_counts(&self) -> Answer<Vec<GenreCount>> {
        self.lock().unwrap().genre_counts()
    }

    fn artists_in_genre(&self, genre: &str) -> Answer<Vec<Artist>> {
        self.lock().unwrap().artists_in_genre(genre)
    }

    fn artist_albums_in_genre(&self, artist: &str, genre: &str) -> Answer<Vec<Album>> {
        self.lock().unwrap().artist_albums_in_genre(artist, genre)
    }

    fn album_tracks_in_genre(
        &self,
        album_artist: &str,
        album_title: &str,
        genre: &str,
    ) -> Answer<Vec<Track>> {
        self.lock()
            .unwrap()
            .album_tracks_in_genre(album_artist, album_title, genre)
    }

    fn hit_albums_anchor_page(
        &self,
        query: &str,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Page<Album>> {
        self.lock()
            .unwrap()
            .hit_albums_anchor_page(query, window, limit)
    }

    fn hit_albums_keys_page(
        &self,
        query: &str,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Vec<String>> {
        self.lock()
            .unwrap()
            .hit_albums_keys_page(query, window, limit)
    }

    fn hit_artists_anchor_page(
        &self,
        query: &str,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Page<Artist>> {
        self.lock()
            .unwrap()
            .hit_artists_anchor_page(query, window, limit)
    }

    fn hit_artists_keys_page(
        &self,
        query: &str,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Vec<String>> {
        self.lock()
            .unwrap()
            .hit_artists_keys_page(query, window, limit)
    }

    fn album_hit_tracks(
        &self,
        album_artist: &str,
        album_title: &str,
        query: &str,
    ) -> Answer<Vec<Track>> {
        self.lock()
            .unwrap()
            .album_hit_tracks(album_artist, album_title, query)
    }

    fn album_is_name_hit(
        &self,
        album_artist: &str,
        album_title: &str,
        query: &str,
    ) -> Answer<bool> {
        self.lock()
            .unwrap()
            .album_is_name_hit(album_artist, album_title, query)
    }

    fn artist_is_name_hit(&self, artist: &str, query: &str) -> Answer<bool> {
        self.lock().unwrap().artist_is_name_hit(artist, query)
    }

    fn hit_albums_in_genre(&self, genre: &str, query: &str) -> Answer<Vec<Album>> {
        self.lock().unwrap().hit_albums_in_genre(genre, query)
    }

    fn hit_artists_in_genre(&self, genre: &str, query: &str) -> Answer<Vec<Artist>> {
        self.lock().unwrap().hit_artists_in_genre(genre, query)
    }

    fn album_hit_tracks_in_genre(
        &self,
        album_artist: &str,
        album_title: &str,
        genre: &str,
        query: &str,
    ) -> Answer<Vec<Track>> {
        self.lock()
            .unwrap()
            .album_hit_tracks_in_genre(album_artist, album_title, genre, query)
    }

    fn hit_genre_counts(&self, query: &str) -> Answer<Vec<GenreCount>> {
        self.lock().unwrap().hit_genre_counts(query)
    }

    fn artists_anchor_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Page<Artist>> {
        self.lock()
            .unwrap()
            .artists_anchor_page(direction, window, limit)
    }

    fn artists_keys_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Vec<String>> {
        self.lock()
            .unwrap()
            .artists_keys_page(direction, window, limit)
    }

    fn albums_anchor_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Page<Album>> {
        self.lock()
            .unwrap()
            .albums_anchor_page(direction, window, limit)
    }

    fn albums_keys_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Vec<String>> {
        self.lock()
            .unwrap()
            .albums_keys_page(direction, window, limit)
    }

    fn genres_anchor_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Page<GenreCount>> {
        self.lock()
            .unwrap()
            .genres_anchor_page(direction, window, limit)
    }

    fn genres_keys_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Vec<String>> {
        self.lock()
            .unwrap()
            .genres_keys_page(direction, window, limit)
    }

    fn artists_in_genre_anchor_page(
        &self,
        genre: &str,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Page<Artist>> {
        self.lock()
            .unwrap()
            .artists_in_genre_anchor_page(genre, direction, window, limit)
    }

    fn artists_in_genre_keys_page(
        &self,
        genre: &str,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Vec<String>> {
        self.lock()
            .unwrap()
            .artists_in_genre_keys_page(genre, direction, window, limit)
    }

    fn artist_albums_in_genre_anchor_page(
        &self,
        artist: &str,
        genre: &str,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Page<Album>> {
        self.lock()
            .unwrap()
            .artist_albums_in_genre_anchor_page(artist, genre, direction, window, limit)
    }

    fn artist_albums_in_genre_keys_page(
        &self,
        artist: &str,
        genre: &str,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Answer<Vec<String>> {
        self.lock()
            .unwrap()
            .artist_albums_in_genre_keys_page(artist, genre, direction, window, limit)
    }

    fn picker_texts(&self, field_id: &str, limit: usize) -> Answer<Vec<String>> {
        self.lock().unwrap().picker_texts(field_id, limit)
    }

    fn picker_numbers(&self, field_id: &str, limit: usize) -> Answer<Vec<i64>> {
        self.lock().unwrap().picker_numbers(field_id, limit)
    }

    fn smart_playlist_tree(&self, id: &PlaylistId) -> Answer<Option<SmartPlaylistTree>> {
        self.lock().unwrap().smart_playlist_tree(id)
    }

    fn custom_smart_playlists(&self) -> Answer<Vec<CustomSmartPlaylist>> {
        self.lock().unwrap().custom_smart_playlists()
    }
}

/// [`PlaylistStore`] for any playlist store behind a shared lock cell — the
/// same shared-ownership forwarding implementation as the Library read
/// port's, for the same reason and under the same ADR 0012 distinction: the
/// port's own full width, test support only, nothing narrowed, nothing
/// hypothetical, no production path constructs one.
impl<T: PlaylistStore + ?Sized> PlaylistStore for Arc<Mutex<T>> {
    fn playlist_generation(&self) -> StoreGeneration {
        self.lock().unwrap().playlist_generation()
    }

    fn load_playlists(&self) -> Answer<Vec<Playlist>> {
        self.lock().unwrap().load_playlists()
    }

    fn load_playlist_entries(&self, id: &PlaylistId) -> Answer<Vec<PlaylistEntry>> {
        self.lock().unwrap().load_playlist_entries(id)
    }

    fn create_playlist(&mut self, name: &str, initial_tracks: &[TrackId]) -> Answer<PlaylistId> {
        self.lock().unwrap().create_playlist(name, initial_tracks)
    }

    fn rename_playlist(&mut self, id: &PlaylistId, new_name: &str) -> Answer<bool> {
        self.lock().unwrap().rename_playlist(id, new_name)
    }

    fn delete_playlist(&mut self, id: &PlaylistId) -> Answer<bool> {
        self.lock().unwrap().delete_playlist(id)
    }

    fn add_playlist_entry(&mut self, id: &PlaylistId, track: &TrackId) -> Answer<bool> {
        self.lock().unwrap().add_playlist_entry(id, track)
    }

    fn remove_playlist_entries(&mut self, id: &PlaylistId, track: &TrackId) -> Answer<bool> {
        self.lock().unwrap().remove_playlist_entries(id, track)
    }

    fn reorder_playlist_entries(&mut self, id: &PlaylistId, ordered: &[TrackId]) -> Answer<bool> {
        self.lock().unwrap().reorder_playlist_entries(id, ordered)
    }
}

/// [`LibraryMutationStore`] for any mutation store behind a shared lock cell —
/// the same shared-ownership forwarding implementation as the Library read
/// port's, for the same reason and under the same ADR 0012 distinction: the
/// port's own full width, test support only, nothing narrowed, nothing
/// hypothetical, no production path constructs one. The mutation port's
/// writes take exclusive references, so the forward locks to the exclusive
/// borrow its methods require.
impl<T: LibraryMutationStore + ?Sized> LibraryMutationStore for Arc<Mutex<T>> {
    fn apply_scan_batch(&mut self, tracks: &[Track]) -> Result<usize, StoreError> {
        self.lock().unwrap().apply_scan_batch(tracks)
    }

    fn record_track_played(
        &mut self,
        id: &TrackId,
        played_at: SystemTime,
    ) -> Result<bool, StoreError> {
        self.lock().unwrap().record_track_played(id, played_at)
    }

    fn set_track_favorite(&mut self, id: &TrackId, favorite: bool) -> Result<bool, StoreError> {
        self.lock().unwrap().set_track_favorite(id, favorite)
    }

    fn apply_tag_edit(
        &mut self,
        id: &TrackId,
        edit: &TagEdit,
        replaygain: &ReplayGainTags,
    ) -> Result<TagEditCommit, StoreError> {
        self.lock().unwrap().apply_tag_edit(id, edit, replaygain)
    }

    fn apply_replaygain_batch(&mut self, tracks: &[Track]) -> Result<usize, StoreError> {
        self.lock().unwrap().apply_replaygain_batch(tracks)
    }

    fn recompute_track_path_keys(
        &mut self,
        policy: crate::path_identity::PathIdentityPolicy,
    ) -> Result<usize, StoreError> {
        self.lock().unwrap().recompute_track_path_keys(policy)
    }

    fn rebuild_track_path_keys(&mut self) -> Result<usize, StoreError> {
        self.lock().unwrap().rebuild_track_path_keys()
    }

    fn remove_library_path(&mut self, root: &std::path::Path) -> Result<usize, StoreError> {
        self.lock().unwrap().remove_library_path(root)
    }

    fn clear_library(&mut self) -> Result<usize, StoreError> {
        self.lock().unwrap().clear_library()
    }

    fn record_full_scan_completed(&mut self, summary: FullScanSummary) -> Result<(), StoreError> {
        self.lock().unwrap().record_full_scan_completed(summary)
    }

    fn stamp_metadata_version(&mut self, version: u32) -> Result<(), StoreError> {
        self.lock().unwrap().stamp_metadata_version(version)
    }

    fn save_smart_playlist(
        &mut self,
        id: Option<&PlaylistId>,
        name: &str,
        tree: &SmartPlaylistTree,
    ) -> Result<PlaylistId, StoreError> {
        self.lock().unwrap().save_smart_playlist(id, name, tree)
    }

    fn rename_smart_playlist(
        &mut self,
        id: &PlaylistId,
        new_name: &str,
    ) -> Result<bool, StoreError> {
        self.lock().unwrap().rename_smart_playlist(id, new_name)
    }

    fn delete_smart_playlist(&mut self, id: &PlaylistId) -> Result<bool, StoreError> {
        self.lock().unwrap().delete_smart_playlist(id)
    }

    fn duplicate_smart_playlist(
        &mut self,
        id: &PlaylistId,
    ) -> Result<Option<PlaylistId>, StoreError> {
        self.lock().unwrap().duplicate_smart_playlist(id)
    }
}

/// [`FingerprintQueryStore`] for any fingerprint query store behind a shared
/// lock cell — the same shared-ownership forwarding implementation and ADR
/// 0012 distinction as the Library read port's.
impl<T: FingerprintQueryStore + ?Sized> FingerprintQueryStore for Arc<Mutex<T>> {
    fn fingerprint_generation(&self) -> StoreGeneration {
        self.lock().unwrap().fingerprint_generation()
    }

    fn fingerprint_record(&self, path: &TrackId) -> Answer<Option<FingerprintRecord>> {
        self.lock().unwrap().fingerprint_record(path)
    }

    fn fingerprint_metadata(&self, path: &TrackId) -> Answer<Option<FingerprintMetadata>> {
        self.lock().unwrap().fingerprint_metadata(path)
    }

    fn all_fingerprint_metadata(&self) -> Answer<Vec<FingerprintMetadata>> {
        self.lock().unwrap().all_fingerprint_metadata()
    }

    fn fingerprint_metadata_under(&self, root: &Path) -> Answer<Vec<FingerprintMetadata>> {
        self.lock().unwrap().fingerprint_metadata_under(root)
    }

    fn ready_fingerprints(
        &self,
        algorithm_version: u32,
        after: Option<&TrackId>,
        limit: usize,
    ) -> Answer<Vec<StoredFingerprint>> {
        self.lock()
            .unwrap()
            .ready_fingerprints(algorithm_version, after, limit)
    }

    fn duplicate_edges(&self) -> Answer<Vec<DuplicateEdge>> {
        self.lock().unwrap().duplicate_edges()
    }
}

/// [`FingerprintMutationStore`] for any fingerprint mutation store behind a
/// shared lock cell — the same shared-ownership forwarding implementation and
/// ADR 0012 distinction as the Library mutation port's.
impl<T: FingerprintMutationStore + ?Sized> FingerprintMutationStore for Arc<Mutex<T>> {
    fn apply_fingerprint_batch(&mut self, writes: &[FingerprintWrite]) -> Answer<usize> {
        self.lock().unwrap().apply_fingerprint_batch(writes)
    }

    fn apply_match_batch(
        &mut self,
        edges: &[DuplicateEdge],
        matched_paths: &[TrackId],
    ) -> Answer<usize> {
        self.lock().unwrap().apply_match_batch(edges, matched_paths)
    }

    fn clear_under(&mut self, root: &Path) -> Answer<usize> {
        self.lock().unwrap().clear_under(root)
    }
}

/// [`StoreMaintenance`] for any maintenance implementation behind a shared
/// lock cell — the same shared-ownership forwarding implementation and ADR
/// 0012 distinction as the other ports'.
impl<T: StoreMaintenance + ?Sized> StoreMaintenance for Arc<Mutex<T>> {
    fn incremental_vacuum_pages(&mut self, pages: u32) -> Answer<VacuumBytes> {
        self.lock().unwrap().incremental_vacuum_pages(pages)
    }

    fn checkpoint_truncate(&mut self) -> Answer<()> {
        self.lock().unwrap().checkpoint_truncate()
    }
}
