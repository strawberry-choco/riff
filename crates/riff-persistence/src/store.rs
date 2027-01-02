//! Application-layer ports for the `SQLite` `Application Store`.
//!
//! The `Application Store` is the single authoritative persistent state of the
//! application (`Library`, `Playlists`, `Settings`). These ports keep the app layer
//! free of infrastructure types: infrastructure implements them over a shared
//! `rusqlite` connection, and the UI never imports `rusqlite` directly.

use crate::errors::StoreError;
use crate::fidelity::{FlaggedTrack, TrackFidelity};
use crate::path_identity::PathIdentityPolicy;
use crate::playlist::{Playlist, PlaylistId};
use crate::rule::{RootBox, RuleBox, RuleChild, RuleValue};
use crate::tag_edit::{ReplayGainTags, TagEdit};
use crate::track::{Album, Artist, GenreCount, SmartPlaylistKind, Track, TrackId};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

/// Per-root filesystem watching state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum WatchState {
    #[default]
    Disabled,
    Enabled,
    Warning(String),
}

/// The audio file extensions the Library Scan indexes, lowercase, no dots —
/// the single source shared by the scanner and the Settings Library pane's
/// format chips (design-handoff issue 12).
pub const AUDIO_EXTENSIONS: &[&str] = &["mp3", "m4a", "aac", "opus", "ogg", "flac", "wav"];

/// The default persisted left-tool order, across all six tool tabs the
/// finished layout offers: Library, Smart Lists, Playlists, Duplicates,
/// Flagged Tracks and Settings. The frontend owns parsing, normalization and
/// encoding; this string is what a fresh or upgraded store carries until the
/// user reorders.
pub const DEFAULT_LEFT_TOOL_ORDER: &str =
    "library,smart_lists,playlists,duplicates,flagged,settings";

/// The default active left tool tab: Library.
pub const DEFAULT_LEFT_TOOL_ACTIVE: &str = "library";

/// The default active right tool tab: Properties.
pub const DEFAULT_RIGHT_TOOL_ACTIVE: &str = "properties";

/// The Library Scan's behavior knobs, projected from the persisted
/// [`ScalarSettings`] and handed to the filesystem walk as an explicit
/// value (design-handoff issue 12). The default is the persisted row's own
/// default, so the historical behavior (hidden entries skipped, every
/// [`AUDIO_EXTENSIONS`] format indexed) is spelled once, in the row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanOptions {
    /// Leave dot-prefixed files and directories out of the walk.
    pub skip_hidden_files: bool,
    /// The enabled audio extensions, lowercase without dots.
    pub formats: Vec<String>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self::from(&ScalarSettings::default())
    }
}

impl From<&ScalarSettings> for ScanOptions {
    fn from(scalars: &ScalarSettings) -> Self {
        Self {
            skip_hidden_files: scalars.skip_hidden_files,
            formats: scalars.scan_formats.clone(),
        }
    }
}

/// One completed full Library Scan's recorded summary (design-handoff
/// issue 12): when it finished and what it saw, served back by
/// [`LibraryQueryStore::last_full_scan`] for the Settings Library pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FullScanSummary {
    /// When the scan completed.
    pub at: SystemTime,
    /// Audio files the scan discovered under the scanned root(s).
    pub files: usize,
    /// Discovered files that could not be indexed (unreadable metadata);
    /// they are skipped, never committed.
    pub errors: usize,
}

/// The single-row scalar preferences persisted in the Application Store's
/// typed settings table. Volume is `None` while the user has not yet moved
/// the slider, so the caller applies its own default.
///
/// `repeat_mode` encodes the playback repeat cycle as an integer so this
/// crate stays dependency-free: 0 = off, 1 = repeat all, 2 = repeat one.
///
/// The Library scan preferences (design-handoff issue 12): `skip_hidden_files`
/// leaves dot-entries out of the scan walk, `scan_formats` lists the enabled
/// audio extensions (subsets of [`AUDIO_EXTENSIONS`]), and
/// `read_embedded_artwork` drives cover resolution.
#[allow(
    clippy::struct_excessive_bools,
    reason = "the struct mirrors the scalar settings row's typed columns"
)]
#[derive(Debug, Clone, PartialEq)]
pub struct ScalarSettings {
    pub volume: Option<f32>,
    pub advanced_mode: bool,
    /// The full appearance choice, encoded as an integer so this crate stays
    /// dependency-free exactly like `repeat_mode` above: `0` = Dark (the
    /// default), `1` = Light, `2` = System, `3` = Dark High Contrast,
    /// `4` = Light High Contrast. The one column is the family and the
    /// High Contrast variant together, so a store can never restore half a
    /// choice.
    pub appearance: i64,
    /// `true` = the Smart Lists sidebar section is folded away (persisted
    /// display preference, restored on launch).
    pub smart_lists_collapsed: bool,
    pub replaygain_enabled: bool,
    /// Which `ReplayGain` pair playback levels at, encoded as an integer so
    /// this crate stays dependency-free exactly like `repeat_mode` above:
    /// `0` = the Track pair (the default), `1` = the Album pair.
    pub replaygain_mode: i64,
    pub shuffle: bool,
    pub repeat_mode: i64,
    /// Skip hidden (dot-prefixed) files and directories during scans.
    pub skip_hidden_files: bool,
    /// The enabled audio extensions, lowercase without dots. Defaults to
    /// every entry of [`AUDIO_EXTENSIONS`].
    pub scan_formats: Vec<String>,
    /// Read artwork embedded in track tags before filesystem fallbacks.
    pub read_embedded_artwork: bool,
    /// Whether the custom title-bar close button quits the app instead of
    /// minimizing it to the system tray. `false` (the default) preserves the
    /// minimize-to-tray behavior.
    pub close_quits_app: bool,
    /// The `ReplayGain` Pass's Settings gating: which value kinds a
    /// library-wide pass writes, both on demand and automatically after
    /// every Library Scan. Both default off, so a scan's behavior is
    /// unchanged until the listener opts in. Force is deliberately NOT
    /// persisted — an automatic pass never redoes finished work.
    pub replaygain_pass_track: bool,
    pub replaygain_pass_album: bool,
    /// Whether a completed Library Scan starts a library-wide Fidelity Pass
    /// automatically. Defaults off; Force is deliberately NOT persisted — an
    /// automatic pass never redoes finished work.
    pub fidelity_pass_after_scan: bool,
    /// Accessibility flag: when `true` the UI suppresses non-essential motion
    /// (view transitions, animated reveals) in favor of instant changes,
    /// honouring the listener's system reduce-motion preference. `false`
    /// (the default) leaves motion as it is.
    pub reduce_motion: bool,
    /// Whether finished background work (a Library Scan, a `ReplayGain` Pass,
    /// a playback failure) raises an OS notification in addition to the
    /// in-app status line. `true` (the default) covers the moments the
    /// listener waits out with the window hidden, so the feature ships on.
    pub system_notifications: bool,
    /// The window's normal-mode frame, in screen points: position and size.
    /// All four are `None` until the frontend has saved a placement, so a
    /// store that never met the nsh frontend leaves the launch size to the
    /// frontend's own default. Full screen is not persisted; a maximized
    /// window carries the bounds it returns to.
    pub window_x: Option<f32>,
    pub window_y: Option<f32>,
    pub window_width: Option<f32>,
    pub window_height: Option<f32>,
    /// Whether the window was maximized when the frame was last saved.
    pub window_maximized: bool,
    /// The left tool rail's tab order, stored as a comma-separated list of
    /// stable tab ids. The frontend parses and normalizes it; this row keeps
    /// the opaque persisted string. Defaults to the six-tab order.
    pub left_tool_order: String,
    /// The active left tool tab's stable id. The frontend falls back to
    /// Library when the stored id is unknown or missing.
    pub left_tool_active: String,
    /// Whether the active left tool tab's pane is open. Defaults open.
    pub left_tool_open: bool,
    /// Whether the shared right pane (Properties or Fidelity) is open.
    /// Defaults folded.
    pub properties_open: bool,
    /// The active right tool tab's stable id (`properties` or `fidelity`).
    /// The frontend parses and normalizes it; this row keeps the opaque
    /// persisted string and defaults to Properties.
    pub right_tool_active: String,
    /// The Background load profile, encoded as an integer so this crate
    /// stays dependency-free exactly like `repeat_mode` above: `0` = Light,
    /// `1` = Balanced (the default), `2` = High, `3` = Full. Unknown stored
    /// values read as Balanced on the session side.
    pub load_profile: i64,
    /// The chosen interface language as a BCP-47 tag, empty meaning follow
    /// the system. The frontend validates the tag against the compiled
    /// dictionaries and owns parsing; this crate round-trips it untouched.
    pub language: String,
}

impl Default for ScalarSettings {
    /// The scanner's historical behavior: hidden files skipped, every
    /// supported format indexed, embedded artwork read. The title-bar close
    /// button minimizes to the tray unless the user opts into quitting.
    fn default() -> Self {
        Self {
            volume: None,
            advanced_mode: false,
            appearance: 0,
            smart_lists_collapsed: false,
            replaygain_enabled: false,
            replaygain_mode: 0,
            shuffle: false,
            repeat_mode: 0,
            skip_hidden_files: true,
            scan_formats: AUDIO_EXTENSIONS
                .iter()
                .map(|extension| (*extension).to_string())
                .collect(),
            read_embedded_artwork: true,
            close_quits_app: false,
            replaygain_pass_track: false,
            replaygain_pass_album: false,
            fidelity_pass_after_scan: false,
            reduce_motion: false,
            system_notifications: true,
            window_x: None,
            window_y: None,
            window_width: None,
            window_height: None,
            window_maximized: false,
            left_tool_order: DEFAULT_LEFT_TOOL_ORDER.to_owned(),
            left_tool_active: DEFAULT_LEFT_TOOL_ACTIVE.to_owned(),
            left_tool_open: true,
            properties_open: false,
            right_tool_active: DEFAULT_RIGHT_TOOL_ACTIVE.to_owned(),
            load_profile: 1,
            language: String::new(),
        }
    }
}

/// The kind of volume a Library Path lives on: local disk, removable media,
/// or a mounted network share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LibraryPathKind {
    /// Local disk.
    Local,
    /// Removable media (USB drive, memory card, optical disc).
    Removable,
    /// Mounted network share.
    Network,
}

impl LibraryPathKind {
    /// The stable persisted spelling of this kind.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Removable => "removable",
            Self::Network => "network",
        }
    }

    /// Parse a persisted kind spelling; unknown spellings yield `None`.
    #[must_use]
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "local" => Some(Self::Local),
            "removable" => Some(Self::Removable),
            "network" => Some(Self::Network),
            _ => None,
        }
    }
}

/// Where a volume identity value comes from. The source is required: a path
/// alone is only ever a local-volume identity, never a removable one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VolumeIdentitySource {
    /// A collection marker file paired with a volume check.
    CollectionMarker,
    /// A volume UUID / GUID or equivalent stable volume identifier.
    StableVolumeId,
    /// A removable or optical volume label, used only as a fallback when no
    /// stable identifier exists.
    RemovableLabel,
    /// A configured network identity for a network Library Path.
    NetworkIdentity,
    /// A local path, for a local Library Path only.
    LocalPath,
}

impl VolumeIdentitySource {
    /// The stable persisted spelling of this identity source.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CollectionMarker => "marker",
            Self::StableVolumeId => "volume_id",
            Self::RemovableLabel => "label",
            Self::NetworkIdentity => "network",
            Self::LocalPath => "local_path",
        }
    }

    /// Parse a persisted identity-source spelling; unknown spellings yield
    /// `None`.
    #[must_use]
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "marker" => Some(Self::CollectionMarker),
            "volume_id" => Some(Self::StableVolumeId),
            "label" => Some(Self::RemovableLabel),
            "network" => Some(Self::NetworkIdentity),
            "local_path" => Some(Self::LocalPath),
            _ => None,
        }
    }
}

/// How a Library Path is identified and what its paths mean.
///
/// The record is the durable registration behind a Library Path: a stable
/// local id, its display label, the raw mount path it was last seen at, its
/// path inside the volume, the volume kind and identity source, the path
/// identity policy observed for the volume, the last-seen time, and whether
/// it is forgotten. `last_mount_path` is the raw prefix authority for the
/// Store; identity comparisons use the comparison key derived from
/// `path_policy`, never raw equality.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryPathRecord {
    /// Stable local identifier, assigned when the record is first saved.
    pub id: String,
    /// User-facing display label (defaults to the last path component).
    pub label: String,
    /// The raw mount path the Store last saw the library root at. This is the
    /// raw path-prefix authority for stored rows.
    pub last_mount_path: PathBuf,
    /// The relative path inside the volume (`""` for the volume root).
    pub path_in_volume: String,
    /// Whether the Library Path lives on local disk, removable media, or a
    /// mounted network share.
    pub kind: LibraryPathKind,
    /// Where the volume identity comes from.
    pub identity_source: VolumeIdentitySource,
    /// The last-known volume identity value, when one is known.
    pub identity_value: Option<String>,
    /// The path identity policy observed for the volume.
    pub path_policy: PathIdentityPolicy,
    /// When the Library Path was last seen available.
    pub last_seen: Option<SystemTime>,
    /// A forgotten registration stays stored but is excluded from matching.
    pub forgotten: bool,
    /// Whether the user opted into a collection marker file for this
    /// removable/optical Library Path. Defaults to `false`: no file is ever
    /// written to a volume without an explicit opt-in.
    pub marker_opt_in: bool,
    /// Whether the user explicitly confirmed a label-only volume identity for
    /// this Library Path. A label-only identity never auto-matches; after an
    /// explicit Locate/preview confirmation this flag lets the confirmed
    /// label match the volume at its confirmed mount.
    pub label_confirmed: bool,
}

/// A stable local id for a newly registered Library Path, derived from its
/// raw path spelling. Shared by the app layer and the Store adapter so a new
/// record gets the same deterministic id whichever side mints it. Legacy
/// rows backfilled by migration 030 keep their `lp-<rowid>` ids.
#[must_use]
pub fn library_path_id_for(path: &std::path::Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.to_string_lossy().hash(&mut hasher);
    format!("lp-{:016x}", hasher.finish())
}

impl LibraryPathRecord {
    /// A local, path-only record for `path`, as a legacy path-only
    /// registration backfills and as a first registration starts.
    #[must_use]
    pub fn local(path: PathBuf) -> Self {
        let label = path.file_name().map_or_else(
            || path.to_string_lossy().into_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        Self {
            id: String::new(),
            label,
            last_mount_path: path,
            path_in_volume: String::new(),
            kind: LibraryPathKind::Local,
            identity_source: VolumeIdentitySource::LocalPath,
            identity_value: None,
            path_policy: PathIdentityPolicy::DEFAULT,
            last_seen: None,
            forgotten: false,
            marker_opt_in: false,
            label_confirmed: false,
        }
    }
}

/// Age threshold for the Lost Gems smart playlist: tracks whose last play is
/// older than this are considered forgotten gems worth resurfacing. Tracks
/// that were never played qualify unconditionally ("unheard" includes
/// never-heard). Lives beside the [`LibraryQueryStore::smart_playlist`] port
/// because it parameterizes that query's semantics; the SQL implementation
/// in infrastructure reads it from here.
pub const LOST_GEMS_THRESHOLD: Duration = Duration::from_hours(2160);

/// The user preferences the settings surface owns: single-row scalar values,
/// library paths, and per-path watch states.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Settings {
    pub scalars: ScalarSettings,
    /// The durable Library Path records in registration order.
    pub library_path_records: Vec<LibraryPathRecord>,
    /// Library root paths in registration order: the active (non-forgotten)
    /// `last_mount_path`s of `library_path_records`, kept in sync by the
    /// store adapter on load and save.
    pub library_paths: Vec<PathBuf>,
    /// Per-path watch state; paths absent from this map default to
    /// [`WatchState::Disabled`].
    pub watch_states: HashMap<PathBuf, WatchState>,
}

/// Port for bringing the `Application Store` schema up to date.
///
/// Implemented by infrastructure over a real `SQLite` connection. Opening the
/// store and running migrations are fatal-startup operations: failures carry a
/// clear message and must never be silently swallowed.
pub trait StoreMigrations {
    /// Open (creating it if needed) the store at `path`, configure the
    /// connection for durability, and apply every pending migration.
    fn open_and_migrate(&self, path: &std::path::Path) -> Result<(), StoreError>;
}

/// Port for reading and writing the Settings section of the `Application
/// Store`.
///
/// Every setter commits as one small durable transaction so a crash right
/// after a change cannot lose it. Implemented by infrastructure over a real
/// `SQLite` connection; app-layer orchestration tests drive this port through
/// mocks.
pub trait SettingsStore: Send {
    /// Load every persisted setting. Missing values yield their defaults:
    /// volume `None` (the caller applies its own fallback), toggles off,
    /// empty path list, no watch states.
    fn load_settings(&self) -> Result<Settings, StoreError>;

    /// Persist the scalar block as one small durable transaction.
    fn save_scalars(&mut self, scalars: &ScalarSettings) -> Result<(), StoreError>;

    /// Replace the library-path list as one small durable transaction.
    ///
    /// Legacy path-only callers: paths that already have a Library Path
    /// record keep its id, label, kind, identity, and policy; new paths are
    /// added as Local records; records for removed paths are deleted.
    fn save_library_paths(&mut self, paths: &[PathBuf]) -> Result<(), StoreError>;

    /// Replace the whole Library Path record list as one small durable
    /// transaction. Recomputes stored Track path keys when a record's path
    /// identity policy changed.
    fn save_library_path_records(
        &mut self,
        records: &[LibraryPathRecord],
    ) -> Result<(), StoreError>;

    /// Replace the whole watch-state map as one small durable transaction.
    fn save_watch_states(
        &mut self,
        states: &HashMap<PathBuf, WatchState>,
    ) -> Result<(), StoreError>;
}

/// One user-playlist entry together with its Library validity: `valid` is
/// true exactly when the referenced Track is still present in the
/// Application Store's Library collection, computed by a SQL LEFT JOIN
/// against tracks. A dangling reference — an entry whose file left the
/// library — stays listed with `valid == false` and its `track` unset;
/// that is product behavior per ADR 0001, not corruption, and it resolves
/// again once the file returns via a rescan. Whether an otherwise known
/// track's file still exists on disk is a filesystem concern no store query
/// can answer: callers apply that check on top of `valid` where playback
/// semantics require it (see `playlist_manager`).
#[derive(Debug, Clone)]
pub struct PlaylistEntry {
    /// The referenced [`TrackId`] (its full file path).
    pub id: TrackId,
    /// The resolved Track when the Library knows it, `None` when dangling.
    pub track: Option<Track>,
    /// Whether the Library collection still contains this entry's track.
    pub valid: bool,
}

/// Port for reading and writing the Playlists section of the `Application
/// Store`.
///
/// Every mutation (create, rename, delete, add entry, remove entries)
/// commits as one immediate durable transaction, so a crash right after the
/// action cannot lose it. Entries are ordered Track references that carry no
/// enforced link to tracks: dangling references stay listed and resolve again
/// once the referenced files return. Implemented by infrastructure over a
/// real `SQLite` connection.
///
/// A name is how the listener finds its row, so it is unique across the whole
/// sidebar — `playlists` and `smart_playlists` together — and both writes that
/// carry a name ([`PlaylistStore::create_playlist`] and
/// [`PlaylistStore::rename_playlist`]) enforce that one rule. It cannot be a
/// table constraint, because no single table holds both kinds of row.
pub trait PlaylistStore {
    /// Load every Playlist in creation order, each with its entries in
    /// playlist order. A fresh store yields an empty `Vec`.
    fn load_playlists(&self) -> Result<Vec<Playlist>, StoreError>;

    /// Load one Playlist's entries in playlist order, each with its Library
    /// validity flag computed by a SQL LEFT JOIN against tracks (see
    /// [`PlaylistEntry`]). Dangling references stay listed with
    /// `valid == false` — ADR 0001 product behavior, never silently
    /// dropped. Unknown playlist ids yield an empty `Vec`.
    fn load_playlist_entries(&self, id: &PlaylistId) -> Result<Vec<PlaylistEntry>, StoreError>;

    /// Create a Playlist named `name` (trimmed) with optional initial Track
    /// references (exact duplicates dropped, order preserved). The generated
    /// id is made unique against existing playlists by suffixing its slug, so
    /// two distinct names that slug alike in one millisecond cannot collide.
    ///
    /// A name is how the listener finds its sidebar row, so one name belongs
    /// to one row across the WHOLE sidebar: creation is refused when any
    /// Playlist or Custom Smart Playlist already answers to `name`, compared
    /// trimmed and lowercased with Rust's full Unicode folding — see
    /// [`Self::rename_playlist`], which enforces the same rule on the other
    /// half of the sidebar. Duplicate names are therefore not allowed, in
    /// either table, under either spelling; `smart_playlists`' own `UNIQUE`
    /// constraint is only a same-case backstop that cannot see across the two
    /// tables. The six Built-in Smart Playlist display names are not part of
    /// this rule — they exist only as code, so refusing them is the
    /// application layer's job.
    fn create_playlist(
        &mut self,
        name: &str,
        initial_tracks: &[TrackId],
    ) -> Result<PlaylistId, StoreError>;

    /// Rename the Playlist with `id` to `new_name` (trimmed). Returns
    /// whether the playlist was found. The same sidebar-wide name rule as
    /// [`Self::create_playlist`] applies, with this Playlist's own row exempt
    /// so a rename that changes nothing never refuses the row it started from.
    fn rename_playlist(&mut self, id: &PlaylistId, new_name: &str) -> Result<bool, StoreError>;

    /// Delete the Playlist with `id` together with its entries. Returns
    /// whether anything was removed.
    fn delete_playlist(&mut self, id: &PlaylistId) -> Result<bool, StoreError>;

    /// Append `track` to the Playlist with `id`. Exact duplicates are
    /// ignored (returns `false`), as are unknown playlist ids.
    fn add_playlist_entry(&mut self, id: &PlaylistId, track: &TrackId) -> Result<bool, StoreError>;

    /// Remove all occurrences of `track` from the Playlist with `id`.
    /// Returns whether anything was removed.
    fn remove_playlist_entries(
        &mut self,
        id: &PlaylistId,
        track: &TrackId,
    ) -> Result<bool, StoreError>;

    /// Persist a new entry order for the Playlist with `id` as ONE immediate
    /// durable transaction: the entries are rewritten to exactly `ordered`
    /// (position 0..n). `ordered` must be a permutation of the playlist's
    /// current entries — callers derive it from loaded state (e.g. the UI's
    /// drag-reorder math), never invent ids. Returns whether the playlist
    /// was found; unknown ids change nothing.
    fn reorder_playlist_entries(
        &mut self,
        id: &PlaylistId,
        ordered: &[TrackId],
    ) -> Result<bool, StoreError>;

    /// The session playlist generation this handle bumps after each
    /// committed playlist mutation (ADR 0002), independent of the Library
    /// generation so entry edits never invalidate Library projections. A
    /// handle shares the implementor's own counter: clones answer the same
    /// counter, so a mutation committed through any clone of the handle is
    /// seen by every holder of the answer.
    ///
    /// This is the read the UI's single read seam wires with: it derives the
    /// counter its Session Projections observe from the ports it keeps, so
    /// the same-store-same-instant rule is enforced by the constructor's
    /// shape rather than re-derived by every wiring site. Widening the port
    /// by this one read is recorded as an ADR 0012 consideration, not a
    /// conflict: it formalizes a read the Composition Root and every test
    /// suite already make through the concrete store type, rather than
    /// growing the contract's vocabulary. It takes no fallible shape — a
    /// wiring read has no failure mode to degrade to.
    #[must_use]
    fn playlist_generation(&self) -> StoreGeneration;
}

/// Session-local monotonically increasing counter bumped after each committed
/// Store mutation (ADR 0002). Session Projections compare the generation they
/// were loaded at against [`Self::current`] and refetch when it moved. The
/// counter lives in memory only and resets on launch; it is never persisted.
#[derive(Clone, Debug, Default)]
pub struct StoreGeneration(Arc<AtomicU64>);

impl StoreGeneration {
    #[must_use]
    pub fn new() -> Self {
        Self(Arc::new(AtomicU64::new(0)))
    }

    /// Record a committed mutation and return the new generation value.
    pub fn bump(&self) -> u64 {
        self.0.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// The current generation; projections reload when this differs from the
    /// generation their cached rows were loaded at.
    pub fn current(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// Generic generation-keyed cache slot — the ONE implementation of "drop
/// when the epoch moved" behind every Session Projection (ADR 0002).
///
/// Holds at most one `(epoch, key, value)` entry stamped with the session
/// [`StoreGeneration`] epoch it was loaded at. Per operation a caller
/// observes the counter exactly once ([`Self::observe`]), serves the cached
/// value while [`Self::holds`] holds, and commits a fresh load through
/// [`Self::store`] or [`Self::slot`] only AFTER its loader succeeded — a
/// failed load leaves the previous entry untouched, so stale-but-present
/// data survives to the next retry.
///
/// Seam machinery: projections own private instances and no code outside a
/// projection's implementation may observe an epoch value. The canonical
/// type lives here beside the counter it keys on, so the library, playback,
/// and app-layer read seams share one audited staleness contract.
pub struct GenerationCache<K, V> {
    /// The session counter this cache is keyed on.
    counter: StoreGeneration,
    /// The single cached entry, if any.
    loaded: Option<LoadedEntry<K, V>>,
}

/// One epoch-stamped cache entry.
struct LoadedEntry<K, V> {
    epoch: u64,
    key: K,
    value: V,
}

impl<K, V> GenerationCache<K, V> {
    /// Key a cache on `counter`; starts empty.
    pub fn new(counter: StoreGeneration) -> Self {
        Self {
            counter,
            loaded: None,
        }
    }

    /// The epoch currently being observed. Read ONCE per operation and
    /// reuse it for both the freshness check and the commit stamp, so a
    /// store commit racing mid-frame cannot split one logical read across
    /// two generations.
    pub fn observe(&self) -> u64 {
        self.counter.current()
    }

    /// Whether an entry is present and stamped with `epoch`.
    pub fn loaded_at(&self, epoch: u64) -> bool {
        self.loaded
            .as_ref()
            .is_some_and(|entry| entry.epoch == epoch)
    }

    /// Whether an entry is present, stamped with `epoch`, and keyed `key`.
    pub fn holds(&self, epoch: u64, key: &K) -> bool
    where
        K: PartialEq,
    {
        self.loaded
            .as_ref()
            .is_some_and(|entry| entry.epoch == epoch && entry.key == *key)
    }

    /// The cached value regardless of epoch — the stale-but-present error
    /// fallback reads through here. Callers that need freshness guard the
    /// read themselves: `if cache.loaded_at(cache.observe()) { cache.peek() }`.
    pub fn peek(&self) -> Option<&V> {
        self.loaded.as_ref().map(|entry| &entry.value)
    }

    /// Drop the cached entry whatever it is stamped with.
    pub fn invalidate(&mut self) {
        self.loaded = None;
    }

    /// Commit `value` as loaded at `epoch` for `key`. The stamp happens
    /// here and nowhere else, so a failed load never advances it.
    pub fn store(&mut self, epoch: u64, key: K, value: V) {
        self.loaded = Some(LoadedEntry { epoch, key, value });
    }

    /// The mutable entry slot stamped `epoch` for `key`: drops any entry
    /// from a different epoch or key and hands out a freshly initialized
    /// default one. The commit step for lazily-filled multi-level bundles —
    /// call only after a successful load.
    pub fn slot(&mut self, epoch: u64, key: &K) -> &mut V
    where
        V: Default,
        K: Clone + PartialEq,
    {
        if !self.holds(epoch, key) {
            self.loaded = Some(LoadedEntry {
                epoch,
                key: key.clone(),
                value: V::default(),
            });
        }
        &mut self.loaded.as_mut().expect("entry just ensured").value
    }
}

// --- Custom Smart Playlist Rule trees ---------------------------------------
//
// A Custom Smart Playlist is its Rule tree: one Root Box of Rules and nested
// Rule Boxes, stored one row per Rule and one per Rule Box by the Application
// Store, and written by [`LibraryMutationStore::save_smart_playlist`] wholesale
// from the editor's draft. This is the type that crosses that boundary in both
// directions — the read hands the editor back exactly what a save takes — and
// the reason it is not simply a [`crate::rule::RootBox`] is that a stored Rule
// can name a field or an operator this build does not know.
//
// Rule and Rule Box ids are generated by the store, are opaque, and never
// appear here: a draft therefore carries no identity that can go stale, and
// anything that has to notice a tree changed keys on the tree's shape.

/// One stored Rule this build cannot interpret, kept as the row's own raw ids.
///
/// An Unreadable Rule has no [`crate::rule::Rule`] representation — the field
/// and operator enums are closed, and `from_stored_id` answering `None` is
/// precisely the detection — so the raw ids ride *beside* the tree rather than
/// inside it. Nothing here repairs, coerces or drops such a row: a save refuses
/// while one is in the draft (re-inserting it would violate the schema's `CHECK`
/// list and fail the transaction with no explanation), and the row's own delete
/// control in the editor is the only way out.
///
/// `box_path` and `position` say where it sits: the path of nested Rule Boxes
/// below the Root Box, counted in *box* children only (Rules are not counted,
/// because this tree holds none of them), plus the row's own stored sibling
/// position. That position can leave a gap in the typed tree's numbering, which
/// is exactly what an unreadable row is — a sibling the typed tree cannot show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadableRule {
    box_path: Vec<usize>,
    position: usize,
    field_id: String,
    operator_id: String,
    negated: bool,
    value: Option<String>,
}

impl UnreadableRule {
    /// The row as stored: where it hangs, and the five columns that say what it
    /// asks. `value` is the raw `TEXT` exactly as it is held, never re-typed.
    #[must_use]
    pub fn new(
        box_path: Vec<usize>,
        position: usize,
        field_id: String,
        operator_id: String,
        negated: bool,
        value: Option<String>,
    ) -> Self {
        Self {
            box_path,
            position,
            field_id,
            operator_id,
            negated,
            value,
        }
    }

    /// The nested boxes this row hangs inside, from the Root Box downward, as
    /// indices into each box's *box* children. Empty for a row in the Root Box.
    #[must_use]
    pub fn box_path(&self) -> &[usize] {
        &self.box_path
    }

    /// The row's stored sibling position among the Rules and Boxes under its
    /// parent — the number that puts it back in the editor's one interleaved
    /// list.
    #[must_use]
    pub fn position(&self) -> usize {
        self.position
    }

    /// The stored `field_id`, verbatim: an id no [`crate::rule::MatchableField`]
    /// is, or a display name some other writer spelled instead of an id.
    #[must_use]
    pub fn field_id(&self) -> &str {
        &self.field_id
    }

    /// The stored `operator_id`, verbatim.
    #[must_use]
    pub fn operator_id(&self) -> &str {
        &self.operator_id
    }

    /// The stored `negated` flag.
    #[must_use]
    pub const fn is_negated(&self) -> bool {
        self.negated
    }

    /// The stored `value` column, raw, or `None` when it is `NULL`.
    #[must_use]
    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }
}

/// A Custom Smart Playlist's whole Rule tree, plus any Rule the store holds
/// that this build cannot read.
///
/// This is what a save writes and what a read returns, so a round-trip is
/// provable: an editor that changes nothing saves exactly what it was given and
/// gets the same value back. The [`crate::rule::RootBox`] is the interpretable
/// tree; [`Self::unreadable`] is the store's honest report that the tree it read
/// is not wholly interpretable — never a repair, never a silent drop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmartPlaylistTree {
    root: crate::rule::RootBox,
    unreadable: Vec<UnreadableRule>,
}

impl SmartPlaylistTree {
    /// The tree a listener authored, with nothing unreadable in it.
    #[must_use]
    pub fn new(root: crate::rule::RootBox) -> Self {
        Self {
            root,
            unreadable: Vec::new(),
        }
    }

    /// The same tree with the rows this build cannot interpret set beside it —
    /// the store read's own constructor.
    #[must_use]
    pub fn with_unreadable(mut self, unreadable: Vec<UnreadableRule>) -> Self {
        self.unreadable = unreadable;
        self
    }

    /// The Root Box, and through it every Rule and nested Rule Box in the
    /// listener's one shared sibling order.
    #[must_use]
    pub fn root(&self) -> &crate::rule::RootBox {
        &self.root
    }

    /// The stored Rules this build cannot interpret, in tree order.
    #[must_use]
    pub fn unreadable(&self) -> &[UnreadableRule] {
        &self.unreadable
    }

    /// How many Rules this build can see. The unreadable rows are deliberately
    /// not counted: a tree of four rows of which one cannot be read holds three
    /// Rules as far as riff is concerned, and says so separately.
    #[must_use]
    pub fn rule_count(&self) -> usize {
        self.root.rule_count()
    }
}

/// One Custom Smart Playlist as the surfaces that *enumerate* lists identify
/// it: the store's id, its saved name, and when it was first saved.
///
/// This is the row half of a Custom Smart Playlist — what
/// [`LibraryQueryStore::custom_smart_playlists`] answers. It deliberately
/// carries no Tracks and no Rule tree: which Tracks match is a separate
/// bounded read, and the tree is [`LibraryQueryStore::smart_playlist_tree`].
/// A consumer that needs more than id, name and creation order is holding the
/// wrong read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomSmartPlaylist {
    /// The store-generated id — what Save minted, never reused.
    pub id: PlaylistId,
    /// The list's saved name, as stored (already trimmed by the write path).
    pub name: String,
    /// When the row was first created. A rename or a re-save never moves it,
    /// which is what makes creation order stable.
    pub created_at: SystemTime,
}

impl CustomSmartPlaylist {
    /// One enumerated list, as the store's row holds it — the read's own
    /// constructor.
    #[must_use]
    pub fn new(id: PlaylistId, name: String, created_at: SystemTime) -> Self {
        Self {
            id,
            name,
            created_at,
        }
    }
}

/// What one Tag Edit's Store commit did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagEditCommit {
    /// The edit changed the effective metadata or the `ReplayGain` facts and
    /// committed as one durable transaction.
    Applied,
    /// The edit named only values the Track already had; nothing was written
    /// and no projection was invalidated.
    Unchanged,
    /// No Track with the request's id exists; nothing was written and no
    /// projection was invalidated.
    TrackUnknown,
}

/// Port for writing the Library collection section of the Application Store.
///
/// Implemented by infrastructure over a real `SQLite` connection. Every call
/// commits as one small durable transaction so an interrupted scan keeps all
/// previously committed batches (spec user story 3).
pub trait LibraryMutationStore {
    /// Upsert scanned Tracks as ONE immediate durable transaction — callers
    /// pass about ten tracks per scan batch. Creates missing Artist/Album
    /// parents (album identity is `(album artist, title)`; year/genre derive
    /// from the first-added track), writes the derived Rust-lowercased
    /// search text, and preserves existing play history (`play_count`,
    /// `last_played`, `date_added`) when a track already exists. Returns the
    /// number of tracks written.
    ///
    /// The scanned metadata is the Track's imported base: it lands in
    /// `track_source_tags`, while `tracks` receives the effective projection
    /// (the base merged with the Track's stored user overrides), so a rescan
    /// refreshes base tags without discarding user edits. Tag Edits are never
    /// served by this method; they go through [`Self::apply_tag_edit`].
    ///
    /// The file's four `ReplayGain` tags import into a **new** Track's row
    /// only: a stored analysis value is never refreshed by a rescan, so an
    /// external re-tag cannot overwrite a measurement. `ReplayGain` moves
    /// through [`Self::apply_replaygain_batch`] and a Tag Edit that carries
    /// it.
    fn apply_scan_batch(&mut self, tracks: &[Track]) -> Result<usize, StoreError>;

    /// Record one completed play for `id` as ONE immediate durable
    /// transaction: `play_count` increments and `last_played` moves to
    /// `played_at` together or not at all, so a crash right after a finished
    /// track cannot lose the play. Returns whether the track was known;
    /// unknown ids change nothing.
    fn record_track_played(
        &mut self,
        id: &TrackId,
        played_at: SystemTime,
    ) -> Result<bool, StoreError>;

    /// Set or clear `id`'s favorite flag as ONE immediate durable
    /// transaction, so a crash right after a toggle cannot lose it. Returns
    /// whether a change was committed: the track was known AND its flag
    /// state actually moved — unknown ids and redundant sets change nothing
    /// (and invalidate no projections).
    fn set_track_favorite(&mut self, id: &TrackId, favorite: bool) -> Result<bool, StoreError>;

    /// Apply one user Tag Edit (and its sparse `ReplayGain` facts, when it
    /// carries any) as ONE immediate durable transaction: write the edit's
    /// changed fields into `track_tag_edits` as user overrides, write the
    /// sparse `ReplayGain` columns, and re-materialize the effective `tracks`
    /// row plus its derived state (search text, album keys, parents, genre
    /// counts) and the affected albums' year/genre/orphans. Play history and
    /// favorite state are untouched.
    ///
    /// An unknown Track answers [`TagEditCommit::TrackUnknown`] with no write
    /// and no generation bump; an edit that changes no effective value answers
    /// [`TagEditCommit::Unchanged`] with no write and no bump. Only
    /// [`TagEditCommit::Applied`] bumps the Library generation and emits
    /// [`StoreChanged::Library`].
    fn apply_tag_edit(
        &mut self,
        id: &TrackId,
        edit: &TagEdit,
        replaygain: &ReplayGainTags,
    ) -> Result<TagEditCommit, StoreError>;

    /// Write the four `ReplayGain` facts of every Track in `tracks` as ONE
    /// immediate durable transaction — the `ReplayGain` Pass's commit.
    ///
    /// Analysis facts only: descriptive metadata, play history, favorite state,
    /// and the Album/Artist parent rows are untouched. Each Track's own four
    /// fields are what gets written, so a caller rewriting one pair passes the
    /// other pair as the Store holds it. Paths the Store no longer knows are
    /// skipped. Returns the number of rows written.
    fn apply_replaygain_batch(&mut self, tracks: &[Track]) -> Result<usize, StoreError>;

    /// Recompute the derived `path_key` of every stored Track from its raw
    /// path under `policy` — the rebuild path for a policy change that
    /// affects all rows. Returns the number of Track rows whose key changed.
    fn recompute_track_path_keys(
        &mut self,
        policy: PathIdentityPolicy,
    ) -> Result<usize, StoreError>;

    /// Recompute the derived `path_key` of every stored Track from its raw
    /// path, resolving each Track's policy from the Library Path records
    /// (or the platform default for a path outside every record). Returns the
    /// number of Track rows whose key changed.
    fn rebuild_track_path_keys(&mut self) -> Result<usize, StoreError>;

    /// Remove everything belonging to the library root `root` as ONE
    /// immediate durable transaction: exactly that root's tracks (component-
    /// boundary membership on the derived policy key, the same rule folder
    /// reads use), albums left without tracks, artists left without albums,
    /// the root's `library_path_records` row, and its `library_paths` row.
    /// Playlist entries referencing removed tracks survive as dangling
    /// references and stay listed until the files return. Returns the number
    /// of tracks removed; an unknown root removes nothing.
    fn remove_library_path(&mut self, root: &std::path::Path) -> Result<usize, StoreError>;

    /// The maintenance wipe: delete the Library collection section's
    /// contents — every track (with its play history), album, and artist —
    /// as ONE immediate durable transaction, so a failure mid-clear cannot
    /// leave partial deletion. Playlists and Settings tables are untouched:
    /// playlist entries referencing wiped tracks survive dangling and stay
    /// listed until the files return via a rescan. Returns the number of
    /// tracks removed.
    fn clear_library(&mut self) -> Result<usize, StoreError>;

    /// Remove the given Tracks from the Library collection as ONE immediate
    /// durable transaction: each Track row and everything that cascades from
    /// it (favorites, play history, fingerprints, duplicate edges, ignored
    /// pairs) goes, then albums and artists left without tracks are cleaned
    /// up and the genre counts rebuilt. Playlist entries stay as dangling
    /// references, the same contract as [`Self::remove_library_path`].
    /// Returns the number of Track rows removed.
    ///
    /// The no-op default serves read-only test doubles; the Application
    /// Store adapter overrides it.
    fn remove_tracks(&mut self, _ids: &[TrackId]) -> Result<usize, StoreError> {
        Ok(0)
    }

    /// Record that the given Track pairs are not duplicates of each other, as
    /// ONE immediate durable transaction. The duplicate projection hides an
    /// ignored edge; a group whose every pair is ignored reads as ignored.
    /// Returns the number of rows inserted (a pair already ignored changes
    /// nothing).
    ///
    /// The no-op default serves read-only test doubles; the Application
    /// Store adapter overrides it.
    fn ignore_duplicate_pairs(
        &mut self,
        _pairs: &[(TrackId, TrackId)],
    ) -> Result<usize, StoreError> {
        Ok(0)
    }

    /// Remove the given pairs' ignore records as ONE immediate durable
    /// transaction, restoring the edge to the duplicate projection. Returns
    /// the number of rows deleted.
    ///
    /// The no-op default serves read-only test doubles; the Application
    /// Store adapter overrides it.
    fn restore_duplicate_pairs(
        &mut self,
        _pairs: &[(TrackId, TrackId)],
    ) -> Result<usize, StoreError> {
        Ok(0)
    }

    /// Record the completion of one full library scan as ONE immediate
    /// durable transaction: the summary overwrites any previous one in the
    /// store's metadata table, and the committed write bumps + notifies the
    /// session Library generation like every Library mutation, so the read
    /// models refetch (design-handoff issues 05 and 12).
    fn record_full_scan_completed(&mut self, summary: FullScanSummary) -> Result<(), StoreError>;

    /// Record that this store's metadata now matches `version`, as ONE
    /// immediate durable transaction. The Library Scan calls it only after a
    /// scan has run to completion: a cancelled or failed scan leaves the
    /// store behind, so the next scan finishes the re-read rather than
    /// believing a partial one.
    fn stamp_metadata_version(&mut self, version: u32) -> Result<(), StoreError>;

    // --- Custom Smart Playlist writes -------------------------------------
    //
    // Four writes, one transaction each, in the same shape as the playlist
    // mutations above. They live on this port because a Custom Smart Playlist
    // is Library collection data, and every one of them moves the session
    // **playlist** generation while it is here — the pairing is odd and is
    // intended: what these writes change is a list's identity and its Rule tree,
    // which is what the playlist counter keys on, while *which Tracks match*
    // moves with the Library generation because membership is a query over
    // Tracks. Nothing on either counter is a third counter.

    /// Write a Custom Smart Playlist's name and whole Rule tree as ONE
    /// immediate durable transaction.
    ///
    /// **Creation is not a separate path**: `id` of `None` inserts the
    /// `smart_playlists` row — which is why the sidebar's `+` writes nothing and
    /// the list first appears in the sidebar on this call — and returns its new
    /// store-generated id. With `id` of `Some` the row is updated **in place**:
    /// its id and `created_at` survive, and its `name` is written, trimmed, from
    /// this call's `name`. That is deliberate and load-bearing: the editor's name
    /// field and its Rule tree are one listener action taken in one form, so both
    /// land in this transaction or neither does. A save that left the name to a
    /// second call could half-apply — the name lands and the tree fails, or the
    /// tree saves and the rename is refused because the name is taken, discarding
    /// what the listener typed while reporting success.
    /// [`Self::rename_smart_playlist`] is therefore not a save's second half but
    /// the sidebar's Rename action: the one write that names a list without
    /// touching its tree.
    ///
    /// The list's boxes and Rules are deleted and re-inserted wholesale from
    /// `tree`, positions and all, renumbered in one dense pass with no gap
    /// management, so a crash partway cannot leave half a rule set and no row of
    /// the previous tree survives.
    ///
    /// Rule and Rule Box ids are generated here, are opaque, and never come
    /// back out — a draft therefore cannot hold a stale identity.
    ///
    /// Refused, writing nothing — neither the name nor the tree — with the reason
    /// carried by [`StoreError::InvalidOperation`]:
    ///
    /// * `tree` holds no Rule, or **any** box inside it — the Root Box included
    ///   — has no children. Nothing riff would have to interpret as "empty" is
    ///   ever stored;
    /// * a Rule in `tree` is not fully formed (the field does not permit the
    ///   comparison, or the value the catalog's widget calls for is missing or
    ///   of the wrong type) — the offender is named by its field;
    /// * `tree` reports an [`UnreadableRule`] ([`SmartPlaylistTree::unreadable`])
    ///   — that row is named by its stored ids and **the save is refused**,
    ///   because re-inserting it would violate the schema's `CHECK` list and
    ///   fail the transaction with no explanation. It is never repaired and
    ///   never silently dropped: removing that row from the draft is what makes
    ///   the same save succeed;
    /// * `name` is held by another sidebar row, in either table, in any case —
    ///   the same rule [`Self::rename_smart_playlist`] enforces, with this
    ///   list's own row exempt when it has one, which is what makes saving a list
    ///   under its own unchanged name legal rather than a conflict with itself.
    ///
    /// A `Some(id)` that no row carries is refused rather than quietly treated as
    /// a create: the draft was written against a list that is gone, and inserting
    /// a second row under it would be exactly the stale identity this shape is
    /// built to make impossible.
    fn save_smart_playlist(
        &mut self,
        id: Option<&PlaylistId>,
        name: &str,
        tree: &SmartPlaylistTree,
    ) -> Result<PlaylistId, StoreError>;

    /// Rename the Custom Smart Playlist with `id` (trimmed) as ONE immediate
    /// durable transaction, replacing only its name. Returns whether the row was
    /// found. The tree is untouched. The sidebar-wide name rule
    /// ([`PlaylistStore::create_playlist`] and
    /// [`Self::save_smart_playlist`] apply the same one) applies, with this
    /// row's own id exempt so a rename that changes nothing never refuses the row
    /// it started from.
    ///
    /// The six Built-in Smart Playlist display names are NOT refused here: they
    /// exist only as code, so shadowing one is the application layer's check.
    fn rename_smart_playlist(
        &mut self,
        id: &PlaylistId,
        new_name: &str,
    ) -> Result<bool, StoreError>;

    /// Delete the Custom Smart Playlist with `id` as ONE immediate durable
    /// transaction, taking its Root Box, every nested Rule Box and every Rule
    /// with it. Returns whether anything was removed.
    ///
    /// Deletion is cascade-only: no other list's tree is rewritten, no Playlist
    /// row or entry is touched, and a Clear Library never reaches any of the
    /// three tables.
    fn delete_smart_playlist(&mut self, id: &PlaylistId) -> Result<bool, StoreError>;

    /// Copy the Custom Smart Playlist with `id` — its name's copy, its whole
    /// Rule tree, freshly generated ids for every box and every Rule, and no row
    /// shared with the original — as ONE immediate durable transaction. Returns
    /// the copy's id, or `None` when no list carries `id`.
    ///
    /// Duplicate is a store operation rather than "read the tree, then save it
    /// again from the frontend", because two transactions cannot promise the
    /// copy's name is still free: it is chosen against the names that exist at
    /// that instant, `Copy of X` first and `Copy of X 2`, `Copy of X 3` … after
    /// it, tested against **both** sidebar tables by the same rule
    /// [`Self::rename_smart_playlist`] enforces.
    ///
    /// The copy is a row-for-row copy of what is stored, so a Rule whose **value**
    /// this build cannot re-type duplicates faithfully — the copy keeps that row
    /// and keeps refusing a save until it is deleted. Nothing is repaired. A Rule
    /// whose `field_id` or `operator_id` this build does not know cannot be
    /// re-inserted by any write (the schema's `CHECK` list holds exactly the ids
    /// this build enumerates), so that Duplicate is refused naming the Rule rather
    /// than dying on the constraint.
    fn duplicate_smart_playlist(
        &mut self,
        id: &PlaylistId,
    ) -> Result<Option<PlaylistId>, StoreError>;
}

/// The sidebar-count totals for the Library collection, answered by ONE
/// store query (design-handoff issue 05): total tracks, distinct artists,
/// distinct `(album artist, title)` albums, and distinct non-empty per-track
/// genre entries. A fresh store answers all zeros.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LibraryCounts {
    /// Total number of stored Tracks.
    pub tracks: usize,
    /// Distinct album artists (the sidebar's Artists rows).
    pub artists: usize,
    /// Distinct `(album artist, title)` albums (the sidebar's Albums rows).
    pub albums: usize,
    /// Distinct non-empty per-track genre entries (the sidebar's Genres
    /// rows); a semicolon-separated tag counts once per entry.
    pub genres: usize,
}

/// The explicit A–Z / Z–A direction of a store listing read. Paged browse
/// reads take this so the direction lands in the query's `ORDER BY`: windows
/// stay aligned when the sort reverses, and `Descending` is exact
/// descending SQL order rather than an in-memory reversal of an ascending
/// copy (paginate-browse-columns spec, user story 15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SortDirection {
    /// A–Z: the list's canonical ascending order.
    Ascending,
    /// Z–A: the exact reversed order, applied in SQL.
    Descending,
}

/// The explicit order of a flat track-listing read
/// ([`LibraryQueryStore::tracks_anchor_page`] /
/// [`LibraryQueryStore::search_anchor_page`]): the canonical path order and
/// its reversal, a title, artist, album or duration order, each ascending and
/// descending. The order lands in the query's `ORDER BY` — windows stay
/// aligned when it changes, and no in-memory copy of a window is ever reversed
/// (the same contract [`SortDirection`] gives the browse reads).
///
/// Every order ends in the path, which is unique, so each is total: two
/// windows cut at different cursors can never show the same row twice. The
/// descending order is its ascending twin with every key reversed — the
/// exact reversal the store's paging contract is pinned against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TrackListOrder {
    /// Path-ascending: the flat list's canonical order (ADR 0003).
    #[default]
    PathAsc,
    /// Path-descending: the exact reversal, applied in SQL.
    PathDesc,
    /// Title A–Z, case-insensitive (`COLLATE NOCASE`), path as the tiebreak.
    TitleAsc,
    /// Title Z–A, case-insensitive, path as the tiebreak.
    TitleDesc,
    /// Artist A–Z, case-insensitive, path as the tiebreak.
    ArtistAsc,
    /// Artist Z–A, case-insensitive, path as the tiebreak.
    ArtistDesc,
    /// Album A–Z, case-insensitive, path as the tiebreak.
    AlbumAsc,
    /// Album Z–A, case-insensitive, path as the tiebreak.
    AlbumDesc,
    /// Shortest first; a track whose length is unknown (a NULL) sorts as the
    /// shortest, the reading the empty `Option` has in memory.
    DurationAsc,
    /// Longest first, unknown lengths last.
    DurationDesc,
}

impl TrackListOrder {
    /// The `ORDER BY` clause this order compiles to. One house for every
    /// spelling, so the listing window and any future count read cannot
    /// disagree.
    #[must_use]
    pub fn order_by(self) -> &'static str {
        match self {
            Self::PathAsc => "path ASC",
            Self::PathDesc => "path DESC",
            Self::TitleAsc => "title COLLATE NOCASE ASC, path ASC",
            Self::TitleDesc => "title COLLATE NOCASE DESC, path DESC",
            Self::ArtistAsc => "artist COLLATE NOCASE ASC, path ASC",
            Self::ArtistDesc => "artist COLLATE NOCASE DESC, path DESC",
            Self::AlbumAsc => "album COLLATE NOCASE ASC, path ASC",
            Self::AlbumDesc => "album COLLATE NOCASE DESC, path DESC",
            Self::DurationAsc => "duration_nanos ASC, path ASC",
            Self::DurationDesc => "duration_nanos DESC, path DESC",
        }
    }
}

/// A Section's or Drill Column's total and its visible window, read as one
/// fact.
///
/// The guarantee is the **acquisition**: the store takes its connection once
/// for the whole read, so no committed write can interleave the two halves and
/// leave a total disagreeing with the rows beside it. Carrying the generation
/// that was current at the read turned out to be inert data across the seam —
/// the cache observes its own epoch before loading and commits at that — so
/// which generation a level was filled at is the Session Projection's concern,
/// not the page's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    total: usize,
    rows: Vec<T>,
}

impl<T> Page<T> {
    /// A page whose total and rows were taken under one connection
    /// acquisition.
    #[must_use]
    pub fn new(total: usize, rows: Vec<T>) -> Self {
        Self { total, rows }
    }

    /// The listing's total, taken in the same acquisition as [`Self::rows`].
    #[must_use]
    pub fn total(&self) -> usize {
        self.total
    }

    /// The visible window, taken in the same acquisition as [`Self::total`].
    #[must_use]
    pub fn rows(&self) -> &[T] {
        &self.rows
    }

    /// Take the window out of the page, consuming it. A Session Projection
    /// caches the rows it will keep showing; the total stays with the page
    /// until then.
    #[must_use]
    pub fn into_rows(self) -> Vec<T> {
        self.rows
    }
}

/// One anchor row a keyset window read resumes from, named by the listing's
/// unique tiebreak identity — the column the listing's `ORDER BY` ends on
/// (a Track path for the track listings, a flagged row's path for the review
/// list, an album/artist identity for the browse columns).
///
/// The anchor row is the boundary row the caller already holds from a cached
/// window. The store adapter derives the keyset comparison from the anchor
/// row's **stored** sort values, so the SQL ordering semantics live in one
/// place and a cursor cannot drift from the listing's `ORDER BY`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ListingAnchor {
    /// The listing's unique tiebreak identity: the anchor row's last
    /// `ORDER BY` column.
    pub id: String,
}

impl ListingAnchor {
    /// An anchor naming the row whose tiebreak identity is `id`.
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into() }
    }

    /// The anchor naming the row with `id`.
    #[must_use]
    pub fn from_id(id: &str) -> Self {
        Self::new(id.to_owned())
    }
}

/// The unique identity of one Album row for a keyset anchor or key page: its
/// `(album_artist, title)` primary key, joined by a unit separator that a tag
/// cannot carry. An Album's `ORDER BY` tiebreak is its title beside the album
/// artist, so the identity is what the adapter looks the anchor row up by.
///
/// [`album_anchor_id_parts`] splits it back; an id that does not split is not
/// a known album identity.
#[must_use]
pub fn album_anchor_id(album_artist: &str, title: &str) -> String {
    format!("{album_artist}\u{1f}{title}")
}

/// The `(album_artist, title)` an [`album_anchor_id`] names, or `None` when
/// `id` is not an album identity.
#[must_use]
pub fn album_anchor_id_parts(id: &str) -> Option<(&str, &str)> {
    id.split_once('\u{1f}')
}

/// Where a keyset window read starts: the start of the listing, a row to read
/// after, or a row to read before.
///
/// * [`Self::Start`] is the listing's first row (the count read asks for the
///   start with limit zero).
/// * [`Self::After`] serves the next window: the rows that come strictly
///   after the anchor row in listing order.
/// * [`Self::Before`] serves the previous window: the rows that come strictly
///   before the anchor row, returned **in listing order** (ascending within
///   the window, not reversed), so a caller can render them the same way it
///   renders a forward window.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ListingWindow {
    /// The listing's first row.
    Start,
    /// The rows strictly after `anchor` in listing order.
    After(ListingAnchor),
    /// The rows strictly before `anchor`, returned in listing order.
    Before(ListingAnchor),
}

impl ListingWindow {
    /// The window that starts at the listing's first row.
    #[must_use]
    pub fn start() -> Self {
        Self::Start
    }

    /// The window of rows strictly after the row whose tiebreak identity is
    /// `id`.
    #[must_use]
    pub fn after(id: impl Into<String>) -> Self {
        Self::After(ListingAnchor::new(id))
    }

    /// The window of rows strictly before the row whose tiebreak identity is
    /// `id`, in listing order.
    #[must_use]
    pub fn before(id: impl Into<String>) -> Self {
        Self::Before(ListingAnchor::new(id))
    }
}

/// A Custom Smart Playlist Rule tree in the Application Store's own spelling:
/// every leaf carries the **stored** field and operator ids and every box
/// carries the stored combine word, so a row this build cannot read stays the
/// data it is.
///
/// That is the whole reason this type exists rather than the port taking
/// [`crate::rule::RootBox`] directly. [`crate::rule`]'s enums are closed, so an
/// Unreadable Rule has no representation in them, and a tree that had to be
/// coerced into [`crate::rule::MatchableField`] to reach a read would have
/// already thrown the row away — or guessed at it. Keying on the id string is
/// also how the store names a field everywhere else: the `smart_rules` row's
/// own `field_id`, and the value pickers' field-keyed reads.
///
/// The value stays typed ([`RuleValue`]) because reading a stored `value`
/// column back into one is the save path's question, not the compiler's: by
/// the time a tree reaches a read, its values are already what the catalog says
/// its field holds. A leaf whose value the compiler cannot use is refused with
/// a reason, never silently ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleTree {
    /// One Rule row: the stored `field_id`, `operator_id`, `negated` flag, and
    /// the value it tests — `None` exactly where the catalog draws no value
    /// input (`is missing`).
    Rule {
        /// The stored field id, `smart_rules.field_id`.
        field_id: String,
        /// The stored operator id, `smart_rules.operator_id`.
        operator_id: String,
        /// Whether the test's answer is inverted.
        negated: bool,
        /// The value tested against, already typed by the field.
        value: Option<RuleValue>,
    },
    /// One Rule Box row: the stored `combine` word and its children in their
    /// single shared sibling order.
    Box {
        /// The stored combine word, `smart_rule_boxes.combine`.
        combine: String,
        /// Rules and Boxes together, in the one sibling numbering.
        children: Vec<RuleTree>,
    },
}

impl RuleTree {
    /// The store's spelling of a tree the frontend can hold: each closed enum
    /// becomes its own stored id and every Rule keeps its typed value, so a
    /// readable draft reaches a read unchanged.
    ///
    /// This is the only place the domain vocabulary is written into stored ids
    /// for a read — a draft, a projection and a listing all go through here, so
    /// no caller can restate the id spelling.
    #[must_use]
    pub fn from_root_box(root: &RootBox) -> Self {
        Self::from_rule_box(root.inner())
    }

    /// One Rule Box and everything under it, spelled as stored ids.
    #[must_use]
    pub fn from_rule_box(boxed: &RuleBox) -> Self {
        Self::Box {
            combine: boxed.combine().stored_id().to_string(),
            children: boxed
                .children()
                .iter()
                .map(|child| match child {
                    RuleChild::Rule(rule) => Self::Rule {
                        field_id: rule.field().stored_id().to_string(),
                        operator_id: rule.comparison().stored_id().to_string(),
                        negated: rule.is_negated(),
                        value: rule.value().cloned(),
                    },
                    RuleChild::Box(nested) => Self::from_rule_box(nested),
                })
                .collect(),
        }
    }

    /// The ONE bridge between the two spellings of a Rule tree.
    ///
    /// [`SmartPlaylistTree`] is the read type: closed enums the editor can
    /// hold, plus the rows this build cannot interpret, kept beside the tree
    /// rather than forced into it. `RuleTree` is a bounded read's input: the
    /// same tree in stored-id spelling, so the query compiler can reject an
    /// unknown field id before any SQL is produced. This is the only place
    /// one becomes the other, and the rule it enforces is the reason it
    /// exists: a tree reporting even one [`UnreadableRule`] converts to
    /// **nothing** — `None`, meaning no query at all, a list that matches
    /// nothing. Guessing at the unreadable row or dropping it and querying
    /// the rest would both answer a question the listener never saved.
    /// Whoever reports the refusal builds its reason from
    /// [`SmartPlaylistTree::unreadable`]; the ids the rows carry are the
    /// store's own and never a frontend-facing identity.
    #[must_use]
    pub fn from_smart_playlist_tree(tree: &SmartPlaylistTree) -> Option<Self> {
        if tree.unreadable().is_empty() {
            Some(Self::from_root_box(tree.root()))
        } else {
            None
        }
    }
}

/// Port for reading the Library collection section of the Application Store.
///
/// Flat-list and search reads are bounded windows (ADR 0003): callers fetch
/// only the visible row range plus a total count, ordered deterministically
/// by the `TrackListOrder` the read names (path-ascending by default).
/// Search parity with the former in-memory
/// implementation is guaranteed by storing a derived Rust-lowercased
/// search-text column at write time and lowercasing the query in Rust here;
/// matching is literal substring (no wildcard semantics).
///
/// ## Listing Pages
///
/// A browse surface that shows a total above a window of rows reads both as
/// one [`Page`] (`*_page` methods): the store takes its connection once for
/// the whole read, so a committed mutation can never leave the total and the
/// rows describing different moments. Which generation a listing was cached
/// at is the Session Projection's question, not the page's.
///
/// Two obligations are part of this interface. A page read must compose
/// private connection-level helpers and never call back through a public
/// method on this trait — the connection lock is not reentrant, so a nested
/// call deadlocks. And a page read takes its cursor anchor and limit from the
/// caller, never a window length it invents: how many rows a surface displays
/// belongs to that surface's Scroll Memory, so the store must not guess at
/// pagination.
///
/// [`Self::folder_track_count`] is deliberately not a page read. It counts an
/// unbounded list that the listing already materialises, so it has no second
/// moment to disagree with.
pub trait LibraryQueryStore {
    /// Resolve one `Track` by its `TrackId` (its full file path). Playback uses
    /// this instead of any in-memory copy. `None` when unknown.
    fn get_track(&self, id: &TrackId) -> Result<Option<Track>, StoreError>;

    /// Which of `ids` already exist in the store. The scan freshness filter
    /// asks this once per read window; adapters with a bulk lookup override
    /// it, while mocks fall back to per-id `get_track` with identical
    /// semantics.
    fn existing_track_ids(&self, ids: &[TrackId]) -> Result<HashSet<TrackId>, StoreError> {
        let mut found = HashSet::new();
        for id in ids {
            if self.get_track(id)?.is_some() {
                found.insert(id.clone());
            }
        }
        Ok(found)
    }

    /// The [`METADATA_VERSION`](crate::track::METADATA_VERSION) this store's
    /// metadata was last written under. A value below the running binary's
    /// means the scan's freshness filter must treat every known path as stale
    /// for one scan; the filter reads this ONCE per scan, never per path.
    fn metadata_version(&self) -> Result<u32, StoreError>;

    /// The flat library list's **keyset** Listing Page at `window` in `order`:
    /// the total number of stored Tracks and one window of `limit` rows, read
    /// as one fact under a single connection acquisition.
    ///
    /// `window` is the cursor anchor — the listing start, the rows strictly
    /// after an anchor row's path, or the rows strictly before one (returned
    /// in listing order). The anchor is named by the row's tiebreak identity
    /// (its path); the adapter derives the keyset comparison from that row's
    /// **stored** sort values so the comparison mirrors `order`'s `ORDER BY`
    /// exactly (case-insensitive title/artist/album, ascending/descending
    /// flips, null-duration placement, and the path tiebreak). A `limit` of
    /// zero with [`ListingWindow::Start`] is the count read: it returns no
    /// rows.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn tracks_anchor_page(
        &self,
        order: TrackListOrder,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Track>, StoreError>;

    /// One keyset window of the flat library list without its total.
    fn tracks_anchor_window(
        &self,
        order: TrackListOrder,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Track>, StoreError> {
        self.tracks_anchor_page(order, window, limit)
            .map(Page::into_rows)
    }

    /// One **key page** of the flat library list: the ordered tiebreak
    /// identities (Track paths) of up to `limit` rows starting at `window` in
    /// `order`, without decoding any Track row. This is the read a cold jump
    /// walks with — it keeps only the last cursor and advances an index
    /// count — before fetching the target window by anchor. A `limit` of zero
    /// returns no identities.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn tracks_keys_page(
        &self,
        order: TrackListOrder,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<TrackId>, StoreError>;

    /// The Library-count totals — tracks, artists, albums, genres — in ONE
    /// query (design-handoff issue 05), so the sidebar-counts read model
    /// costs one store round trip per generation instead of four queries.
    /// Genre semantics match [`Self::genre_counts`]: distinct non-empty
    /// per-track genre entries.
    fn library_counts(&self) -> Result<LibraryCounts, StoreError>;

    /// Every smart playlist's unbounded total in [`SmartPlaylistKind::ALL`]
    /// order — how many tracks each list would contain with no limit
    /// (design-handoff issue 05). Membership semantics are exactly the
    /// [`Self::smart_playlist`] queries' filters; the `Lost Gems` count is
    /// relative to the current clock like the list itself.
    fn smart_list_counts(&self) -> Result<Vec<(SmartPlaylistKind, usize)>, StoreError>;

    /// Every Track id in the collection, ordered by full path ascending —
    /// the canonical flat ordering (ADR 0003). Serves Queue Fill: the whole
    /// Library loads into the Playback Queue in this order when playback
    /// starts from an empty queue.
    fn all_track_ids(&self) -> Result<Vec<TrackId>, StoreError>;

    /// Every ignored duplicate pair, ordered by its first then second path.
    /// The duplicate projection removes these edges from the visible groups.
    /// A read-only suite that does not exercise duplicate resolution leaves
    /// the default's empty answer.
    fn duplicate_ignores(&self) -> Result<Vec<(TrackId, TrackId)>, StoreError> {
        Ok(Vec::new())
    }

    /// The search listing's **keyset** Listing Page at `window` in `order`:
    /// the match total and one window of `limit` rows, read as one fact under
    /// a single connection acquisition.
    ///
    /// The same search predicate the listing applies (`search_text`
    /// substring) is applied **before** the keyset window, and the anchor
    /// comparison is the same one [`Self::tracks_anchor_page`] uses — the
    /// anchor row's stored sort values drive it, mirroring `order`'s
    /// `ORDER BY` exactly (case-insensitive title/artist/album,
    /// ascending/descending flips, null-duration placement, and the path
    /// tiebreak). A `limit` of zero with [`ListingWindow::Start`] is the
    /// count read: it returns no rows.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn search_anchor_page(
        &self,
        query: &str,
        order: TrackListOrder,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Track>, StoreError>;

    /// One keyset window of the search listing without its total.
    fn search_anchor_window(
        &self,
        query: &str,
        order: TrackListOrder,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Track>, StoreError> {
        self.search_anchor_page(query, order, window, limit)
            .map(Page::into_rows)
    }

    /// One **key page** of the search listing: the ordered tiebreak
    /// identities (Track paths) of up to `limit` matching rows starting at
    /// `window` in `order`, without decoding any Track row. The search
    /// predicate is applied before the keyset window, exactly like
    /// [`Self::search_anchor_page`]. A `limit` of zero returns no identities.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn search_keys_page(
        &self,
        query: &str,
        order: TrackListOrder,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<TrackId>, StoreError>;

    // --- Custom Smart Playlist reads (rule trees as SQL) ------------------

    /// A Custom Smart Playlist's **keyset** Listing Page at `window` in
    /// `order`: the total number of Tracks its Rule tree matches and one
    /// window of `limit` of them, read as one fact under a single connection
    /// acquisition.
    ///
    /// The compiled rule predicate (with `needle` combined in by `AND`) is
    /// applied **before** the keyset window, and the anchor comparison is the
    /// same one [`Self::tracks_anchor_page`] uses — the anchor row's stored
    /// sort values drive it, mirroring `order`'s `ORDER BY` exactly. An
    /// unreadable tree is refused before any SQL is prepared, the same
    /// refusal the listing's rule predicate gives. A `limit` of zero with
    /// [`ListingWindow::Start`] is the count read: it returns no rows.
    ///
    /// # Errors
    /// Returns the compiler's reason for an unreadable tree, or
    /// [`StoreError::InvalidOperation`] when the read fails.
    fn custom_smart_playlist_anchor_page(
        &self,
        tree: &RuleTree,
        order: TrackListOrder,
        needle: Option<&str>,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Track>, StoreError>;

    /// One keyset window of a Custom Smart Playlist without its total.
    fn custom_smart_playlist_anchor_window(
        &self,
        tree: &RuleTree,
        order: TrackListOrder,
        needle: Option<&str>,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Track>, StoreError> {
        self.custom_smart_playlist_anchor_page(tree, order, needle, window, limit)
            .map(Page::into_rows)
    }

    /// One **key page** of a Custom Smart Playlist: the ordered tiebreak
    /// identities (Track paths) of up to `limit` matching rows starting at
    /// `window` in `order`, without decoding any Track row. The compiled
    /// rule predicate (with `needle` combined in) is applied before the keyset
    /// window, exactly like [`Self::custom_smart_playlist_anchor_page`]. A
    /// `limit` of zero returns no identities.
    ///
    /// # Errors
    /// Returns the compiler's reason for an unreadable tree, or
    /// [`StoreError::InvalidOperation`] when the read fails.
    fn custom_smart_playlist_keys_page(
        &self,
        tree: &RuleTree,
        order: TrackListOrder,
        needle: Option<&str>,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<TrackId>, StoreError>;

    /// Every artist in the collection, name-ascending (byte-wise, matching
    /// the former UI sort). Each artist's `albums` lists its composite keys
    /// (`"album artist - title"`) in the canonical browsing order — year
    /// descending with missing years last, then title ascending — so callers
    /// never re-sort.
    fn all_artists(&self) -> Result<Vec<Artist>, StoreError>;

    /// One artist's albums in canonical browsing order: year descending with
    /// missing years last (treated as 0), then title ascending byte-wise.
    /// Each album carries its track ids in album-track order (track number
    /// ascending with missing numbers first, path tiebreak). Unknown artists
    /// yield an empty `Vec`.
    fn artist_albums(&self, artist: &str) -> Result<Vec<Album>, StoreError>;

    /// One album's tracks in full, in canonical album-track order: track
    /// number ascending with missing numbers first (the legacy
    /// `unwrap_or(0)` slot), then path tiebreak. Unknown albums yield an
    /// empty `Vec`.
    fn album_tracks(&self, album_artist: &str, album_title: &str)
    -> Result<Vec<Track>, StoreError>;

    /// Whether any stored Track lives under `folder` (component-boundary
    /// membership on the derived path key under the policy resolved for
    /// `folder` from the Library Path records — or the platform default
    /// outside every record — so a sibling sharing a byte prefix, `a` vs
    /// `ab`, never matches and case/Unicode rules follow the volume policy).
    /// Backed by the indexed derived key beside each stored Track path; there
    /// is no folder table.
    fn folder_has_audio(&self, folder: &std::path::Path) -> Result<bool, StoreError>;

    /// Whether any stored Track under `folder` matches the search query
    /// (same substring semantics as [`Self::search_anchor_page`]: the query is
    /// lowercased in Rust and matched literally against the derived
    /// Rust-lowercased search text).
    fn folder_has_search_match(
        &self,
        folder: &std::path::Path,
        query: &str,
    ) -> Result<bool, StoreError>;

    /// Every Track id under `folder`, ordered by full path exactly like the
    /// former in-memory tree listing (component-wise `Path` order).
    fn track_ids_in_folder_tree(
        &self,
        folder: &std::path::Path,
    ) -> Result<Vec<TrackId>, StoreError>;

    /// The Tracks directly inside `folder` (their parent is exactly
    /// `folder`), ordered by track number ascending with missing numbers
    /// first, then filename — the former in-memory direct-listing order.
    fn tracks_in_folder(&self, folder: &std::path::Path) -> Result<Vec<Track>, StoreError>;

    /// How many tracks live under `folder` (component-boundary membership on
    /// the derived policy key, the same membership as
    /// [`Self::track_ids_in_folder_tree`]) — the per-music-folder count the
    /// Settings Library pane shows (design-handoff issue 05).
    fn folder_track_count(&self, folder: &std::path::Path) -> Result<usize, StoreError>;

    /// The last completed full library scan's summary — when it finished and
    /// what it saw — as recorded by
    /// [`LibraryMutationStore::record_full_scan_completed`]. `None` when no
    /// scan has ever completed in this store (design-handoff issue 12).
    fn last_full_scan(&self) -> Result<Option<FullScanSummary>, StoreError>;

    /// The direct child directories of `folder` that contain at least one
    /// stored Track anywhere beneath them, name-ascending (`PathBuf` order,
    /// like the former in-memory tree walk). Derived purely from stored
    /// track paths: a child counts as a directory when some stored track
    /// lives deeper inside it.
    fn subdirs_with_audio(&self, folder: &std::path::Path) -> Result<Vec<PathBuf>, StoreError>;

    /// Compute one read-only smart playlist as a store query, reproducing
    /// the former in-memory semantics precisely: the same filters, ordering
    /// tie-breaks (including display-title fallbacks), limits, and the
    /// ninety-day Lost Gems threshold. Tracks arrive ready to render — the
    /// former id list plus per-id resolution composed into one result.
    fn smart_playlist(
        &self,
        kind: SmartPlaylistKind,
        limit: usize,
    ) -> Result<Vec<Track>, StoreError>;

    /// Every genre entry carrying at least one stored Track, name-ascending
    /// (byte-wise), each with its per-track count aggregated from the
    /// tracks' own genre metadata — not the albums' derived genre column.
    /// A stored genre string is split on `;` (each segment trimmed; empty
    /// segments dropped), so `"Rock; Jazz"` yields one row for `Rock` and
    /// one for `Jazz`, each counting the track once. Tracks whose genre is
    /// missing or empty aggregate into nothing: there is no row for them.
    /// The sidebar's total-genres count is this list's length.
    ///
    /// **Unbounded, and recorded as a follow-up rather than fixed here.** Its
    /// two consumers ask a membership question over the *whole* Library —
    /// "is this genre one the listener has?" before drilling in, and "what is
    /// this genre's track count?" in the inspector — so a bound here would not
    /// answer a smaller list, it would report a real genre as absent. It is
    /// also not a per-frame read: both call sites reach it through the genre
    /// Session Projection, which fetches once per store generation and hands
    /// out an `Arc` clone after that, and its length is the listener's
    /// distinct genre-entry count rather than their track count. The
    /// follow-up, if the Genres listing ever needs a capped list read of its
    /// own, is to page it through [`Self::genres_anchor_page`] — which already
    /// answers a window plus the total — and to give the two membership
    /// questions a point read, not to bound this one. Deliberately **not**
    /// reused by the picker reads below: they answer a different question, on
    /// a bounded path, per picker open.
    fn genre_counts(&self) -> Result<Vec<GenreCount>, StoreError>;

    /// Every artist having at least one Track with genre `genre`,
    /// name-ascending, each with only the album keys of albums holding at
    /// least one matching track, in canonical browsing order. A track
    /// matches when `genre` equals one of its semicolon-separated (trimmed)
    /// genre entries — exact, so `"Indie Rock"` never matches `"Rock"`.
    /// Unknown genres yield an empty `Vec`.
    fn artists_in_genre(&self, genre: &str) -> Result<Vec<Artist>, StoreError>;

    /// One artist's albums holding at least one Track with genre `genre`,
    /// in canonical browsing order, each carrying only its matching track
    /// ids in album-track order. Matching follows [`Self::artists_in_genre`]
    /// (semicolon-separated entries). Unknown artists or genres yield an
    /// empty `Vec`.
    fn artist_albums_in_genre(&self, artist: &str, genre: &str) -> Result<Vec<Album>, StoreError>;

    /// One album's Tracks with genre `genre`, in canonical album-track
    /// order: track number ascending with missing numbers first, then path
    /// tiebreak. Matching follows [`Self::artists_in_genre`]
    /// (semicolon-separated entries). Unknown albums or genres yield an
    /// empty `Vec`.
    fn album_tracks_in_genre(
        &self,
        album_artist: &str,
        album_title: &str,
        genre: &str,
    ) -> Result<Vec<Track>, StoreError>;

    // --- Entity hit reads (search across Library sections) -----------------

    /// The hit-album Drill Column's **keyset** Listing Page for `query` at
    /// `window`: the hit total and one window of `limit` albums in the
    /// canonical browsing order, read as one fact under a single connection
    /// acquisition.
    ///
    /// The hit predicate ([`Self::hit_albums_anchor_page`]'s) is applied **before**
    /// the keyset window, and the anchor comparison mirrors the canonical
    /// browsing order exactly (album artist ascending, coalesced year
    /// descending, title ascending) from the anchor row's stored sort values.
    /// The anchor names an album by its identity (see
    /// [`album_anchor_id`]). A `limit` of zero with [`ListingWindow::Start`]
    /// is the count read: it returns no rows.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn hit_albums_anchor_page(
        &self,
        query: &str,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Album>, StoreError>;

    /// One keyset window of the hit-album listing without its total.
    fn hit_albums_anchor_window(
        &self,
        query: &str,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Album>, StoreError> {
        self.hit_albums_anchor_page(query, window, limit)
            .map(Page::into_rows)
    }

    /// One **key page** of the hit-album listing: the ordered album
    /// identities (see [`album_anchor_id`]) of up to `limit` hit albums
    /// starting at `window`, without decoding any album row. The hit
    /// predicate is applied before the keyset window.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn hit_albums_keys_page(
        &self,
        query: &str,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<String>, StoreError>;

    /// The hit-artist Drill Column's **keyset** Listing Page for `query` at
    /// `window`: the hit total and one window of `limit` artists,
    /// name-ascending, read as one fact under a single connection acquisition.
    ///
    /// The hit predicate ([`Self::hit_artists_anchor_page`]'s) is applied **before**
    /// the keyset window, and the anchor comparison mirrors the
    /// name-ascending order from the anchor row's stored name. The anchor
    /// names an artist by its name. A `limit` of zero with
    /// [`ListingWindow::Start`] is the count read: it returns no rows.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn hit_artists_anchor_page(
        &self,
        query: &str,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Artist>, StoreError>;

    /// One keyset window of the hit-artist listing without its total.
    fn hit_artists_anchor_window(
        &self,
        query: &str,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Artist>, StoreError> {
        self.hit_artists_anchor_page(query, window, limit)
            .map(Page::into_rows)
    }

    /// One **key page** of the hit-artist listing: the ordered artist names
    /// of up to `limit` hit artists starting at `window`, without decoding
    /// any artist row. The hit predicate is applied before the keyset window.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn hit_artists_keys_page(
        &self,
        query: &str,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<String>, StoreError>;

    /// One album's tracks that match `query`, in canonical album-track
    /// order (track number ascending with missing numbers first, path
    /// tiebreak). Unknown albums yield an empty `Vec`.
    fn album_hit_tracks(
        &self,
        album_artist: &str,
        album_title: &str,
        query: &str,
    ) -> Result<Vec<Track>, StoreError>;

    /// Whether `album` is itself a name hit for `query` — its album artist
    /// or title matches case-insensitively — as opposed to a track hit.
    /// Unknown albums yield `false`.
    fn album_is_name_hit(
        &self,
        album_artist: &str,
        album_title: &str,
        query: &str,
    ) -> Result<bool, StoreError>;

    /// Whether `artist` is itself a name hit for `query` — its own name
    /// matches case-insensitively — as opposed to an album or track hit.
    /// Unknown artists yield `false`.
    fn artist_is_name_hit(&self, artist: &str, query: &str) -> Result<bool, StoreError>;

    /// Every hit album within `genre` for `query`, in the canonical browsing
    /// order. An album appears when it holds at least one track with `genre`
    /// (semicolon-separated entries, exactly like [`Self::artists_in_genre`])
    /// and is itself a hit — its album artist or title matches, or a
    /// genre-bearing member track matches. Each returned album carries only
    /// the genre-bearing hit track ids in canonical album-track order.
    ///
    /// This is an unbounded whole-list read: the genre-scoped hit columns
    /// materialize and slice their rows in Rust rather than paging through the
    /// store, so it carries no offset or limit.
    fn hit_albums_in_genre(&self, genre: &str, query: &str) -> Result<Vec<Album>, StoreError>;

    /// Every hit artist within `genre` for `query`, name-ascending. An artist
    /// appears when at least one of its albums is a genre-scoped hit (holds a
    /// `genre`-bearing track and is itself a hit); each artist carries only
    /// those genre-scoped hit-album keys in canonical browsing order.
    ///
    /// This is an unbounded whole-list read: the genre-scoped hit column
    /// materializes and slices its rows in Rust, so it carries no offset or
    /// limit.
    fn hit_artists_in_genre(&self, genre: &str, query: &str) -> Result<Vec<Artist>, StoreError>;

    /// One album's tracks that match `query` among the tracks carrying
    /// `genre` (semicolon-separated entries), in canonical album-track
    /// order.
    fn album_hit_tracks_in_genre(
        &self,
        album_artist: &str,
        album_title: &str,
        genre: &str,
        query: &str,
    ) -> Result<Vec<Track>, StoreError>;

    /// Every genre containing at least one hit track, name-ascending, with
    /// its hit-track count. Semicolon-separated genre segments split exactly
    /// like [`Self::genre_counts`] — a hit track tagged `"Rock; Jazz"`
    /// counts once per entry.
    fn hit_genre_counts(&self, query: &str) -> Result<Vec<GenreCount>, StoreError>;

    // --- Paged browse reads (paginate-browse-columns) ----------------------
    //
    // The browse columns (Artists, Albums, Genres) and the genre drill-downs
    // serve anchored windows with authoritative totals exactly like the flat
    // and hit listings (ADR 0003). Each windowed read takes the list's
    // explicit [`SortDirection`] so the A–Z / Z–A toggle lands in the SQL
    // `ORDER BY` — a window stays aligned when the sort reverses, and
    // descending is exact descending SQL order, not an in-memory reversal.

    /// The Artists root's **keyset** Listing Page at `window` for
    /// `direction`: the artist total and one window of `limit` artists, each
    /// carrying its album keys, read as one fact under a single connection
    /// acquisition.
    ///
    /// The anchor comparison mirrors the listing's name order
    /// (`name COLLATE NOCASE ASC|DESC`) from the anchor row's stored name; the
    /// anchor names an artist by its name. A `limit` of zero with
    /// [`ListingWindow::Start`] is the count read: it returns no rows.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn artists_anchor_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Artist>, StoreError>;

    /// One keyset window of the Artists root without its total.
    fn artists_anchor_window(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Artist>, StoreError> {
        self.artists_anchor_page(direction, window, limit)
            .map(Page::into_rows)
    }

    /// One **key page** of the Artists root: the ordered artist names of up
    /// to `limit` artists starting at `window` in `direction`, without
    /// decoding any artist row.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn artists_keys_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<String>, StoreError>;

    /// The Albums root's **keyset** Listing Page at `window` for `direction`:
    /// the album total and one window of `limit` albums in the flat browsing
    /// order or its exact reversal, read as one fact under a single
    /// connection acquisition.
    ///
    /// The anchor comparison mirrors the mixed-direction browsing order
    /// exactly (`album_artist COLLATE NOCASE ASC, COALESCE(year, 0) DESC,
    /// title COLLATE NOCASE ASC`, and its exact reversal) from the anchor
    /// row's stored sort values; the anchor names an album by its identity
    /// (see [`album_anchor_id`]). A `limit` of zero with
    /// [`ListingWindow::Start`] is the count read: it returns no rows.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn albums_anchor_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Album>, StoreError>;

    /// One keyset window of the Albums root without its total.
    fn albums_anchor_window(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Album>, StoreError> {
        self.albums_anchor_page(direction, window, limit)
            .map(Page::into_rows)
    }

    /// One **key page** of the Albums root: the ordered album identities
    /// (see [`album_anchor_id`]) of up to `limit` albums starting at `window`
    /// in `direction`, without decoding any album row.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn albums_keys_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<String>, StoreError>;

    /// The Genres root's **keyset** Listing Page at `window` for `direction`:
    /// the genre total and one window of `limit` entries, read as one fact
    /// under a single connection acquisition.
    ///
    /// The anchor comparison mirrors the listing's genre-name order
    /// (`genre ASC|DESC`) from the anchor row's genre name; the anchor names
    /// a genre by its name. A `limit` of zero with [`ListingWindow::Start`]
    /// is the count read: it returns no rows.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn genres_anchor_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<GenreCount>, StoreError>;

    /// One keyset window of the Genres root without its total.
    fn genres_anchor_window(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<GenreCount>, StoreError> {
        self.genres_anchor_page(direction, window, limit)
            .map(Page::into_rows)
    }

    /// One **key page** of the Genres root: the ordered genre names of up to
    /// `limit` entries starting at `window` in `direction`, without any
    /// per-genre count work beyond the listing's own.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn genres_keys_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<String>, StoreError>;

    /// The genre drill-down's **keyset** Listing Page of artists within
    /// `genre` at `window`: the total and one window of `limit` artists, read
    /// as one fact under a single connection acquisition.
    ///
    /// The anchor comparison mirrors the name order (`name ASC|DESC`) from the
    /// anchor row's stored name; the anchor names an artist by its name. A
    /// `limit` of zero with [`ListingWindow::Start`] is the count read: it
    /// returns no rows.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn artists_in_genre_anchor_page(
        &self,
        genre: &str,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Artist>, StoreError>;

    /// One keyset window of a genre's artists without its total.
    fn artists_in_genre_anchor_window(
        &self,
        genre: &str,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Artist>, StoreError> {
        self.artists_in_genre_anchor_page(genre, direction, window, limit)
            .map(Page::into_rows)
    }

    /// One **key page** of a genre's artists: the ordered artist names of up
    /// to `limit` artists starting at `window` in `direction`.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn artists_in_genre_keys_page(
        &self,
        genre: &str,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<String>, StoreError>;

    /// The artist-and-genre drill-down's **keyset** Listing Page at `window`:
    /// the album total and one window of `limit` albums, read as one fact
    /// under a single connection acquisition.
    ///
    /// The anchor comparison mirrors the drill-down's order exactly
    /// (`COALESCE(year, 0) DESC, title COLLATE NOCASE ASC` and its exact
    /// reversal, scoped to `artist`'s albums that hold `genre`) from the
    /// anchor row's stored sort values; the anchor names an album by its
    /// identity (see [`album_anchor_id`]). A `limit` of zero with
    /// [`ListingWindow::Start`] is the count read: it returns no rows.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn artist_albums_in_genre_anchor_page(
        &self,
        artist: &str,
        genre: &str,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Album>, StoreError>;

    /// One keyset window of an artist's albums within a genre without its
    /// total.
    fn artist_albums_in_genre_anchor_window(
        &self,
        artist: &str,
        genre: &str,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Album>, StoreError> {
        self.artist_albums_in_genre_anchor_page(artist, genre, direction, window, limit)
            .map(Page::into_rows)
    }

    /// One **key page** of an artist's albums within a genre: the ordered
    /// album identities (see [`album_anchor_id`]) of up to `limit` albums
    /// starting at `window` in `direction`, without decoding any album row.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn artist_albums_in_genre_keys_page(
        &self,
        artist: &str,
        genre: &str,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<String>, StoreError>;

    // --- Custom Smart Playlist value pickers ------------------------------
    //
    // A Rule's value picker offers what the Library actually holds. Both
    // reads are keyed on the Rule's **field id string** — `"genre"`,
    // `"artist"`, `"album_artist"`, `"album"`, `"sample_rate"`,
    // `"channels"` — and the adapter resolves that id through its own
    // field-id → `tracks`-column table, gated by this crate's field catalog,
    // so a column name is never taken from input and an id that is not a
    // pickable field is rejected before any query is built. Each is a
    // `DISTINCT` read over `tracks`, over the very column a Rule tests, and
    // not over the `albums` / `artists` entity tables the browse listings
    // read: a pickable value has to be one the tested column can contain.
    // The consequence is deliberate — the Artists listing shows `Unknown
    // Artist` for a track whose artist tag is absent, but that fallback
    // lives in the entity key, so the picker can never offer it and "is
    // missing" is how those tracks are asked for.

    /// At most `limit` distinct values of the pickable **text** field
    /// `field_id`, ordered byte-wise ascending, read as one bounded query.
    ///
    /// Absent values are excluded rather than surfaced as an empty entry: a
    /// `NULL` or all-whitespace tag offers nothing a Rule could match. Genre
    /// is the one text field stored as a `;`-separated set, so its distinct
    /// values are the tag's trimmed *entries* — `"Ambient; Techno"` yields
    /// `Ambient` and `Techno` and never the combined string, matching the
    /// whole-segment semantics [`Self::genre_counts`] aggregates with.
    ///
    /// The bound is the store's, not the caller's: the answer never exceeds
    /// `limit` values however large the Library is, so a 20,000-track Library
    /// cannot fill a picker pane, and `limit` of `0` answers empty. An
    /// `field_id` that is not a pickable text field — an id no field is, a
    /// field the catalog gives a typed control for, or one whose value is a
    /// number — is an [`StoreError`], never an empty list that hides the
    /// mistake.
    fn picker_texts(&self, field_id: &str, limit: usize) -> Result<Vec<String>, StoreError>;

    /// At most `limit` distinct values of the pickable **numeric** field
    /// `field_id`, ascending, read as one bounded query.
    ///
    /// Absent here means `NULL` alone: a stored `0` is a present value and is
    /// offered like any other. The same bound and unknown-field rules as
    /// [`Self::picker_texts`] apply, with the same `DISTINCT`-over-`tracks`
    /// shape, and the same refusal of an id that is not a pickable numeric
    /// field.
    fn picker_numbers(&self, field_id: &str, limit: usize) -> Result<Vec<i64>, StoreError>;

    // --- Custom Smart Playlist tree read ----------------------------------

    /// The whole Rule tree of the Custom Smart Playlist with `id` as the store
    /// holds it, or `None` when no list carries that id.
    ///
    /// One read of the three rule tables in one connection acquisition: the Root
    /// Box, every nested Rule Box and every Rule, each in its stored sibling
    /// order, so what comes back preserves nesting and order across Rules and
    /// Boxes drawn as one interleaved list. It is the draft a save is written
    /// from, and the assertion that a saved tree reads back identical is made
    /// against this.
    ///
    /// A Rule whose stored `field_id` or `operator_id` this build cannot read —
    /// and a value it cannot re-type for its field — is not guessed at, dropped
    /// or repaired: it is returned beside the tree as an [`UnreadableRule`]
    /// carrying the row's own raw ids and where it sits. A schema `CHECK`
    /// constrains writes, not reads, so such a row is genuinely readable, and
    /// the closed field and operator enums mean it has no [`crate::rule::Rule`]
    /// representation to force it into.
    ///
    /// A list whose row exists but whose tree is not a whole tree — no Root Box,
    /// or boxes belonging to another list — is a store inconsistency this read
    /// reports as an error rather than inventing a box for.
    fn smart_playlist_tree(&self, id: &PlaylistId)
    -> Result<Option<SmartPlaylistTree>, StoreError>;

    /// Every Custom Smart Playlist the listener has saved — id, name and
    /// `created_at` — in **creation order**: the order the listener made them.
    ///
    /// This is the *which lists exist* question, and nothing else: no Tracks,
    /// no Rule tree, no counts. A re-save or a rename keeps the row's
    /// `created_at` and therefore its position, so the order a listener built
    /// is the order every consumer — the sidebar's custom rows and the
    /// Settings page's list column — shows. The six Built-in Smart Playlists
    /// are code, not rows, and never appear here.
    fn custom_smart_playlists(&self) -> Result<Vec<CustomSmartPlaylist>, StoreError>;

    /// The session Library generation this handle bumps after each committed
    /// Library mutation (ADR 0002). A handle shares the implementor's own
    /// counter: clones answer the same counter, so a mutation committed
    /// through any clone of the handle is seen by every holder of the
    /// answer.
    ///
    /// This is the read the UI's single read seam wires with: it derives the
    /// counter its Session Projections observe from the ports it keeps, so
    /// the same-store-same-instant rule is enforced by the constructor's
    /// shape rather than re-derived by every wiring site. Widening the port
    /// by this one read is recorded as an ADR 0012 consideration, not a
    /// conflict: it formalizes a read the Composition Root and every test
    /// suite already make through the concrete store type, rather than
    /// growing the contract's vocabulary. It takes no fallible shape — a
    /// wiring read has no failure mode to degrade to.
    #[must_use]
    fn library_generation(&self) -> StoreGeneration;
}

/// How much of the Library has a current-version Fidelity Passport, broken
/// down by outcome. `total = ready + silent + failed + unanalyzed`; every
/// Track with no row at the requested `analysis_version` counts as
/// `unanalyzed`.
///
/// `flagged` is independent of that part invariant: it counts
/// current-version rows a Fidelity Pass flagged — a non-zero finding mask or
/// a failed analysis — so a Failed Track counts in both `failed` and
/// `flagged`, while unanalyzed and stale-version rows never count here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FidelityCoverage {
    pub total: usize,
    pub ready: usize,
    pub silent: usize,
    pub failed: usize,
    /// Current-version rows with a non-zero finding mask or a failed
    /// analysis.
    pub flagged: usize,
    pub unanalyzed: usize,
}

/// The freshness stamp stored beside a Fidelity Passport row: the analysis
/// version that produced it and the source file's length and modification
/// time at that moment. The library-wide pass compares a Track's current
/// source stamp against this without loading the full Passport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FidelityStamp {
    pub analysis_version: u32,
    pub source_len: u64,
    pub source_mtime_nanos: i64,
}

/// The Fidelity Passport store port: a Track's measured report, keyed by its
/// path, with its own session generation.
///
/// Fidelity writes are deliberately outside the Library generation: a
/// targeted analysis must not make Library listings and detail reads refetch.
/// Library mutations (scan, tag edit, removal, Clear Library) never bump this
/// generation either; a Passport that cascades away with its removed Track is
/// covered by the Library notice, while facts for surviving Tracks stay
/// untouched.
pub trait FidelityStore: Send + Sync {
    /// Upsert every row in one immediate durable transaction.
    ///
    /// A targeted run passes a batch of one. An empty batch is a no-op: no
    /// transaction, no generation bump, no notice. A failure rolls the whole
    /// batch back and bumps nothing. Each row must be internally consistent:
    /// `Ready` and `Silent` carry `facts = Some` and `error = None`; `Failed`
    /// carries `facts = None` and `error = Some`.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when a row is inconsistent,
    /// a referenced Track does not exist, a value cannot be stored, or the
    /// transaction fails.
    fn upsert_fidelity_batch(&self, rows: &[TrackFidelity]) -> Result<(), StoreError>;

    /// One Track's stored Passport at any analysis version, or `None` when
    /// the Track has no row. Callers compare `analysis_version` with the
    /// current constant to decide freshness.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails or the
    /// stored row cannot be decoded.
    fn track_fidelity(&self, id: &TrackId) -> Result<Option<TrackFidelity>, StoreError>;

    /// How many Library Tracks carry a Passport at `analysis_version`,
    /// counted once per Track. Rows at any other version count as
    /// unanalyzed, and an empty Library answers all zeros.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the aggregate read
    /// fails.
    fn fidelity_coverage(&self, analysis_version: u32) -> Result<FidelityCoverage, StoreError>;

    /// Every stored Passport stamp at `analysis_version`, keyed by the Track
    /// path. Rows at any other version are omitted, and no full Passport
    /// record is loaded.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn fidelity_stamps(
        &self,
        analysis_version: u32,
    ) -> Result<HashMap<TrackId, FidelityStamp>, StoreError>;

    /// One window of the flagged review list at `analysis_version`: rows
    /// joined from `tracks` and `track_fidelity` at the requested version,
    /// filtered by the flagged predicate — a non-zero finding mask or a
    /// failed analysis, the same predicate [`FidelityCoverage::flagged`]
    /// counts — so the header count and the served rows cannot disagree.
    /// Ordered by `tracks.path` ascending; the window starts at `window`
    /// (the listing start, the rows after a path, or the rows before a path
    /// returned in path order) and is capped by `limit`. A `limit` of zero
    /// with [`ListingWindow::Start`] is the count read: it returns no rows.
    /// Tracks with no row at the version, and rows at any other version,
    /// are never served. Each row joins the Track to its Passport's summary
    /// at the version — status, error and finding mask — as a
    /// [`FlaggedTrack`].
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn flagged_page(
        &self,
        analysis_version: u32,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<FlaggedTrack>, StoreError>;

    /// One **key page** of the flagged review list: the ordered tiebreak
    /// identities (paths) of up to `limit` flagged rows starting at `window`,
    /// without joining or decoding any Track row. This is the read a cold
    /// jump walks with — it keeps only the last cursor and advances an index
    /// count, never full-row window decode — before fetching the target
    /// window by anchor. A `limit` of zero returns no identities.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the read fails.
    fn flagged_keys_page(
        &self,
        analysis_version: u32,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<String>, StoreError>;

    /// The session fidelity generation bumped after each committed fidelity
    /// batch. Clones share the implementor's own counter.
    #[must_use]
    fn fidelity_generation(&self) -> StoreGeneration;
}

/// Notification the `Application Store` emits (best-effort) over a
/// crossbeam channel sender whenever a committed mutation bumps its Library
/// or Fidelity session generation (ADR 0002). `BackendEvents` drains this
/// channel on the frontend frame path, coalesces rapid bumps, and surfaces
/// them as `BackendEvents`. The playlist and fingerprint generations have no
/// variant here: their readers are the session projections, which observe the
/// counters directly — the bump itself, not a notice about it, is the
/// mutation's observable.
///
/// Invariant (emit-beside-bump): every committed Library mutation in the
/// `SqliteStore` adapter sends exactly one [`StoreChanged::Library`] over the
/// sender, immediately after bumping the Library generation; every committed
/// fidelity batch sends exactly one [`StoreChanged::Fidelity`] immediately
/// after bumping the fidelity generation. A mutation that fails to commit
/// sends nothing.
#[derive(Debug, Clone, PartialEq)]
pub enum StoreChanged {
    /// The session Library generation moved to `gen` on a committed
    /// Library mutation (scan batch, play recording, tag edit, remove,
    /// clear). It is also the generation **which tracks match** a Custom
    /// Smart Playlist moves with, because membership is a query over these
    /// Tracks — the Rule tree's own writes are below, and move this counter
    /// never. `BackendEvents` coalesces these to roughly four per second.
    Library(u64),
    /// The session fidelity generation moved to `gen` on a committed
    /// Fidelity Passport batch. `BackendEvents` coalesces these like Library
    /// changes; Library mutations never send this and fidelity writes never
    /// send [`StoreChanged::Library`].
    Fidelity(u64),
}

// --- Library Path relocation preview (ticket 06) --------------------------

/// A request to compute the relocation map for one Library Path from its
/// registered root to a candidate mounted root.
///
/// The request is data, not a policy decision: the caller supplies the old
/// root and policy the Library Path record carries and the candidate root
/// and path identity policy observed for the volume at the new mount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelocationRequest {
    /// The stable local id of the Library Path record being relocated.
    pub library_path_id: String,
    /// The raw registered root (`last_mount_path`) the stored Track paths
    /// are currently anchored at.
    pub old_root: PathBuf,
    /// The raw candidate mount path the Library Path would move to.
    pub new_root: PathBuf,
    /// The path identity policy stored on the Library Path record: the
    /// policy the stored Track keys were derived under, and the policy used
    /// to select the affected Tracks.
    pub old_policy: PathIdentityPolicy,
    /// The path identity policy observed on the candidate volume: the
    /// policy used for destination keys and destination collision checks.
    pub new_policy: PathIdentityPolicy,
    /// The volume identity observed for the candidate root at preview time.
    /// The commit revalidates it against the live record so a stale preview
    /// cannot apply to a different volume.
    pub expected_identity: Option<String>,
}

/// One stored Track path and the path it maps to after relocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathRewrite {
    /// The raw stored Track path (and Track id) before relocation.
    pub from: PathBuf,
    /// The raw path the Track would carry after relocation.
    pub to: PathBuf,
}

/// Something that blocks a relocation preview from being confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelocationCollision {
    /// A destination path is already occupied by a Track outside the
    /// relocation set.
    DestinationExists {
        /// The moving Track's raw source path.
        source: PathBuf,
        /// The destination path that already exists in the Store.
        destination: PathBuf,
    },
    /// Two moving Tracks would land on the same destination path, or a
    /// duplicate edge's endpoints would collapse onto one path.
    DuplicateDestination {
        /// The first colliding source path.
        source_a: PathBuf,
        /// The second colliding source path.
        source_b: PathBuf,
        /// The shared destination path.
        destination: PathBuf,
    },
    /// The candidate root is the same as, contains, or lies inside another
    /// active (non-forgotten) Library Path root under the comparison policy.
    RootOverlap {
        /// The other active Library Path's registered root.
        other_root: PathBuf,
        /// A human-readable description of the overlap relation.
        detail: String,
    },
    /// Two moving Tracks would keep distinct destination spellings that
    /// compare equal under the candidate policy, so the destination volume
    /// cannot hold them as distinct paths.
    PolicyReinterpretation {
        /// One colliding destination path.
        path_a: PathBuf,
        /// The other colliding destination path.
        path_b: PathBuf,
    },
}

/// The read-only result of a relocation preview: the complete path map, the
/// exact affected row counts, and every collision that blocks confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelocationPreview {
    /// The Library Path record id the preview was computed for.
    pub library_path_id: String,
    /// The registered old root being relocated.
    pub old_root: PathBuf,
    /// The candidate new root.
    pub new_root: PathBuf,
    /// The volume identity the preview was computed against: the request's
    /// `expected_identity` when supplied, otherwise the record's last-known
    /// `identity_value`.
    pub volume_identity: Option<String>,
    /// The candidate policy (`request.new_policy`) used for destination
    /// keys and collision checks.
    pub policy: PathIdentityPolicy,
    /// Every affected Track's source and destination path, ordered by raw
    /// source path ascending.
    pub rewrites: Vec<PathRewrite>,
    /// Number of affected Track rows (`rewrites.len()`).
    pub track_count: usize,
    /// Number of `playlist_entries` rows referencing an affected Track.
    pub playlist_entry_count: usize,
    /// Number of `track_fingerprints` rows for affected Tracks.
    pub fingerprint_count: usize,
    /// Number of `track_fidelity` rows for affected Tracks.
    pub fidelity_count: usize,
    /// Number of `duplicate_edges` rows with at least one endpoint in the
    /// relocation set, each edge counted once.
    pub duplicate_edge_count: usize,
    /// Number of mapped destination paths that do not currently exist on
    /// disk (a filesystem probe run after the Store read).
    pub missing_files: usize,
    /// Every collision that blocks confirmation; empty when confirmable.
    pub collisions: Vec<RelocationCollision>,
}

impl RelocationPreview {
    /// Whether the preview carries no collisions and can be confirmed.
    #[must_use]
    pub fn is_confirmable(&self) -> bool {
        self.collisions.is_empty()
    }
}

/// The confirmed relocation map a commit applies: the original request, the
/// exact rewrite list that was previewed, and the affected counts.
///
/// The commit re-runs selection inside its transaction and refuses the plan
/// when the live selection, root, or volume identity differs from this one
/// (a stale preview).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelocationPlan {
    /// The request the preview was computed for.
    pub request: RelocationRequest,
    /// The volume identity the preview was computed against (see
    /// [`RelocationPreview::volume_identity`]).
    pub volume_identity: Option<String>,
    /// Every affected Track's source and destination path exactly as
    /// previewed, ordered by raw source path ascending.
    pub rewrites: Vec<PathRewrite>,
    /// Number of affected Track rows (`rewrites.len()`).
    pub track_count: usize,
    /// Number of `playlist_entries` rows referencing an affected Track.
    pub playlist_entry_count: usize,
    /// Number of `track_fingerprints` rows for affected Tracks.
    pub fingerprint_count: usize,
    /// Number of `track_fidelity` rows for affected Tracks.
    pub fidelity_count: usize,
    /// Number of `duplicate_edges` rows with at least one affected endpoint.
    pub duplicate_edge_count: usize,
}

impl RelocationPlan {
    /// Build the plan for `request` from a preview, copying the rewrite
    /// list, volume identity, and counts exactly as previewed.
    #[must_use]
    pub fn from_preview(preview: &RelocationPreview, request: RelocationRequest) -> Self {
        Self {
            request,
            volume_identity: preview.volume_identity.clone(),
            rewrites: preview.rewrites.clone(),
            track_count: preview.track_count,
            playlist_entry_count: preview.playlist_entry_count,
            fingerprint_count: preview.fingerprint_count,
            fidelity_count: preview.fidelity_count,
            duplicate_edge_count: preview.duplicate_edge_count,
        }
    }
}

/// What a committed relocation rewrote, by table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RelocationResult {
    /// Number of Track rows whose stored path was rewritten.
    pub tracks: usize,
    /// Number of `playlist_entries` rows whose Track reference was rewritten.
    pub playlist_entries: usize,
    /// Number of `track_fingerprints` rows whose path was rewritten.
    pub fingerprints: usize,
    /// Number of `track_fidelity` rows whose path was rewritten.
    pub fidelity: usize,
    /// Number of `duplicate_edges` rows whose endpoint paths were rewritten.
    pub duplicate_edges: usize,
}

/// Port for previewing and committing a Library Path relocation.
///
/// [`Self::preview_relocation`] is read-only and reports the map, counts,
/// and collisions. [`Self::commit_relocation`] applies a confirmed
/// [`RelocationPlan`] as one immediate durable transaction, refusing a stale
/// plan or any live collision.
pub trait RelocationPreviewStore: Send {
    /// Compute the relocation map for `request` without writing to the
    /// Store or moving any session generation.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the Library Path record
    /// does not exist, the request's old root or old policy does not match
    /// the stored record, or a stored Track selected through the policy key
    /// cannot be mapped under the old root.
    fn preview_relocation(
        &self,
        request: &RelocationRequest,
    ) -> Result<RelocationPreview, StoreError>;

    /// Apply `plan` as one immediate durable transaction that rewrites every
    /// path-keyed row in the relocation set together — Tracks, Playlist
    /// entry references, Fingerprints, Fidelity rows, canonical duplicate
    /// edge endpoints, the Library Path root record, its legacy path row,
    /// and any root Watch State — while preserving every non-path fact.
    ///
    /// The Store re-runs preview selection inside the transaction and
    /// refuses the whole plan, writing nothing, when the live rewrite list or
    /// affected counts differ from `plan`, any collision exists, or the
    /// Library Path record's stored root, policy, or volume identity no
    /// longer matches the previewed request and candidate volume. A refused
    /// or failed commit moves no session generation and sends no change
    /// notice; a successful one moves the Library, Playlist, Fingerprint,
    /// and Fidelity generations once each.
    ///
    /// # Errors
    /// Returns [`StoreError::InvalidOperation`] when the plan is stale, a
    /// collision exists, the Library Path record is missing, or the
    /// transaction fails.
    fn commit_relocation(&mut self, plan: &RelocationPlan) -> Result<RelocationResult, StoreError>;
}
