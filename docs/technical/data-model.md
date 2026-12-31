# Data Model

This document describes the concrete types that make up riff's state: the stored entities in `riff-persistence`, the playback domain types in `riff-playback`, the two session structs, and the port traits that define the boundaries infrastructure implements. The Application Store (`riff.sqlite3`) is the single authoritative — and single — implementation of collection semantics: there is no second in-memory copy of the library, and views read the store through port queries and Session Projections. See [./architecture.md](./architecture.md) for where these types live and how crates may use them.

## Stored Entities (`riff-persistence`)

The persistence contract has no dependencies — no serde, no I/O. Its types are plain data plus pure logic.

### TrackId

```rust
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TrackId(pub String);
```

A newtype wrapper around a `String`. A track's identity is its full file path: `TrackId::from_path` builds the id from `PathBuf::to_string_lossy()`. `TrackId` is `Hash` and `Eq`, and it keys the store's `tracks` table (primary key `path`) and playlist entries.

### Track

```rust
#[derive(Debug, Clone)]
pub struct Track {
    pub id: TrackId,
    pub file_path: PathBuf,
    pub metadata: TrackMetadata,
    pub duration: Option<Duration>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
    pub play_count: u32,
    pub last_played: Option<SystemTime>,
    pub date_added: Option<SystemTime>,
    pub search_text: String,
}
```

A single audio file in the library. `duration`, `sample_rate`, and `channels` are optional because they come from metadata probing and may be unavailable for some files. `play_count`, `last_played`, and `date_added` are the per-track play-history facts persisted in the store's `tracks` table. `search_text` is the derived lowercased search corpus (title, artist, album, album artist) that the store's search queries match against.

### TrackMetadata

```rust
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackMetadata {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub genre: Option<String>,
    pub year: Option<u32>,
    pub composer: Option<String>,
    pub comment: Option<String>,
    pub replaygain_track_gain: Option<f32>,
    pub replaygain_track_peak: Option<f32>,
    pub replaygain_album_gain: Option<f32>,
}
```

The effective track metadata: the descriptive tags imported from the file at first catalog, merged with any user Tag Edits stored in the Application Store. Every field is optional. Helper methods provide display fallbacks: `display_title` falls back to the file stem (underscores replaced with spaces), `display_artist` to `"Unknown Artist"`, `display_album` to `"Unknown Album"`, and `display_album_artist` to the track artist. `search_text` lowercases title, artist, album, and album artist into a single searchable string.

The four `ReplayGain` fields are stored facts, imported from a file's tags when the Track is first cataloged and never re-imported by a rescan. Track gain and track peak drive playback leveling when it is enabled; the album pair is shared by every Track of the Album. They are not part of `TagEdit` — the inline editor's ReplayGain rows commit them through their own Store write — and they are never written back to a file except by an explicit Tag Export.

### Tag layers and the effective Track (migration 35)

`crates/riff-persistence/src/tag_edit.rs` owns the sparse, tri-state Tag Edit contract: `TagField` names the ten editable descriptive fields, `TagChange<T>` is `Set(T)` or `Clear`, `TagEdit` carries one optional change per field, and `ReplayGainTags` carries the four sparse ReplayGain facts. `TagEdit` never contains ReplayGain fields and `MetadataWriter::write_tags` is the explicit Tag Export port, not part of Tag Edit.

The Store keeps the imported file tags and the user's edits apart from the effective Track row:

- `track_source_tags` holds the imported file tags per Track (`path` primary key, `REFERENCES tracks(path) ON DELETE CASCADE`), written only by Library Scan batches.
- `track_tag_edits` holds sparse overrides as `(path, field)` rows (`REFERENCES tracks(path) ON DELETE CASCADE`, typed `text_value`/`number_value` columns constrained by the field kind). No row inherits the base tag, a value row overrides it, and a row with both values `NULL` is an explicit clear (a tombstone that hides later base values).
- `tracks` keeps the **effective** descriptive metadata row every read selects. `LibraryMutationStore::apply_tag_edit` and `apply_scan_batch` merge the base tags with the overrides in one transaction and project the result into `tracks`, along with the derived `search_text`, `album_artist_key`/`album_title_key`, `artists`/`albums` parents, album year/genre derivation, and `track_genre_counts`. All existing reads, indexes, rules, pickers, smart lists, and the 23-column Track projection therefore see one coherent Track without changing their SQL.

Migration 35 (`035_track_tag_edits`) creates both tables and backfills `track_source_tags` from the existing `tracks` metadata; existing effective rows are unchanged and `METADATA_VERSION` stays 2. Both tables cascade when a Track is removed by `remove_tracks`, `remove_library_path`, or `clear_library`, and `commit_relocation` rewrites their paths in the same transaction as the other path-keyed rows.

### Album

```rust
#[derive(Debug, Clone)]
pub struct Album {
    pub title: String,
    pub artist: String,
    pub tracks: Vec<TrackId>,
    pub year: Option<u32>,
    pub genre: Option<String>,
}
```

An aggregate of tracks grouped by album. The store keys albums by the composite `(album_artist, title)` pair, surfaced in queries as the `"album_artist - album"` string. `tracks` is kept sorted by track number (missing numbers first, path tiebreak).

### Artist

```rust
#[derive(Debug, Clone)]
pub struct Artist {
    pub name: String,
    pub albums: Vec<String>,
}
```

An artist and the list of album keys attributed to them. The name used is the album artist when present.

### CoverSource

```rust
#[derive(Debug, Clone)]
pub enum CoverSource {
    Embedded(Vec<u8>),
    Filesystem(PathBuf),
    None,
}
```

Where a track's cover art comes from: bytes embedded in the file's tags, an image file on disk, or nowhere. This type is not serialized; it is a transient value passed to the cover loader.

### Fingerprint records (`riff-persistence/src/fingerprint.rs`)

Acoustic duplicate detection keeps its persistence contract beside the library ports. Fingerprints stay **off** `Track`: every Track read would otherwise carry a multi-kilobyte payload it does not need.

```rust
pub enum FingerprintStatus { Ready, TooShort, Unreadable } // stored as ready | too_short | unreadable

pub struct FingerprintMetadata {
    pub path: TrackId,
    pub algorithm_version: u32,
    pub duration_nanos: Option<i64>,
    pub source_len: i64,
    pub source_mtime_nanos: Option<i64>,
    pub status: FingerprintStatus,
    pub error: Option<String>,
    pub matched: bool,
    pub computed_at_nanos: i64,
}

pub struct FingerprintRecord { /* FingerprintMetadata fields + fingerprint: Option<Vec<u8>> */ }

pub struct FingerprintWrite { /* path, algorithm_version, duration_nanos,
    source_len, source_mtime_nanos, status, fingerprint, error */ }

pub struct StoredFingerprint { pub path: TrackId, pub duration_nanos: Option<i64>, pub fingerprint: Vec<u8> }

pub struct DuplicateEdge {
    pub track_a: TrackId,
    pub track_b: TrackId,
    pub confidence: f64,
    pub overlap_ratio: f64,
}

pub struct VacuumBytes { pub pages_reclaimed: u32, pub bytes_reclaimed: u64, pub remaining_free_pages: u32 }
```

`FingerprintMetadata` is every column except the compressed BLOB — the shape selection and coverage read and the only fingerprint shape the Duplicate Tracks projection consumes. `FingerprintRecord` adds the BLOB for single-Track inspection, and `StoredFingerprint` is the narrower payload the matcher streams. `FingerprintWrite` deliberately carries no `matched` or `computed_at_nanos`: the store stamps its own clock and always inserts `matched = 0`. `DuplicateEdge` requires `track_a < track_b` (Rust byte order, matching SQLite's default `BINARY` collation); confidence and overlap are the pair's matcher score and overlap ratio.

### PlaybackState, RepeatMode, PlaybackPosition (`riff-playback`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState { Stopped, Playing, Paused }

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RepeatMode { #[default] None, All, One }

#[derive(Debug, Clone, Copy, Default)]
pub struct PlaybackPosition {
    pub current: std::time::Duration,
    pub total: Option<std::time::Duration>,
}
```

`PlaybackState` is the playback state machine. `RepeatMode` drives queue repetition (`None -> All -> One -> None` via `toggle_repeat`). `PlaybackPosition` carries the current elapsed time and the optional total; it is not serialized.

### PlaybackCommand and PlaybackUpdate (`riff-playback`)

```rust
pub enum PlaybackCommand {
    Play(TrackId), Pause, Resume, Stop, Seek(Duration), SetVolume(f32),
    Next, Previous, PlayNext(TrackId), AddToQueue(TrackId),
    AddMany(Vec<TrackId>), PlayPause,
}

pub enum PlaybackUpdate {
    StateChanged(PlaybackState),
    PositionChanged(PlaybackPosition),
    TrackChanged(TrackId),
    TrackEnded,
    Error(String),
}
```

These are the messages that cross the playback channels. `PlaybackCommand` flows from the UI and tray (through their recording `ChannelTransport`s) to the audio engine; `PlaybackUpdate` flows back from the engine to the Playback Coordinator. Neither is serialized. See [./threading-model.md](./threading-model.md) for the channel directions.

### PlaybackQueue (`riff-playback`)

```rust
#[derive(Debug, Clone, Default)]
pub struct PlaybackQueue {
    pub tracks: Vec<TrackId>,
    pub current_index: Option<usize>,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub shuffled_indices: VecDeque<usize>,
    pub shuffle_history: Vec<usize>,
}
```

The playback queue and its shuffle/repeat state. `next()` and `previous()` implement ordering, shuffle (using `fastrand` to permute `shuffled_indices`), and repeat semantics; `shuffle_history` lets `previous()` walk back through a shuffled sequence. Mutation helpers include `append`, `insert_next`, `remove`, `set_shuffle`, `toggle_repeat`, and `clear`.

## Session State

The former single `AppState` split into two session structs (ADR 0009), each behind its own `Arc<Mutex<_>>` and owned by the capability that mutates it. Neither is persisted as a whole: the library collection lives only in the Application Store and is read through port queries and Session Projections, and playlists are a Session Projection refreshed from the store after each committed change.

### `PlaybackSession` (`riff-playback/src/app/state.rs`)

The half the audio engine, Playback Coordinator, and transports touch:

```rust
pub struct PlaybackSession {
    pub queue: PlaybackQueue,
    pub playback_state: PlaybackState,
    pub current_position: PlaybackPosition,
    pub current_volume: f32,
    pub muted: bool,
    pub replaygain_enabled: bool,
}
```

`muted` is independent of `current_volume` — the slider keeps its value while muted, and the engine always receives `effective_volume()`, so muting never moves the slider. `replaygain_enabled` opts into loudness normalization; the engine applies each track's peak-capped gain during decoding.

### `LibrarySession` (`riff-backend/src/app/state.rs`)

Everything that is not playback — selection, views, search, library roots and their statuses, scan status, browse mode, UI flags, and per-root watch states:

```rust
pub struct LibrarySession {
    pub selected_track: Option<TrackId>,
    pub view_mode: ViewMode,
    pub search_query: String,
    pub library_paths: LibraryPaths,   // record-backed fact-set: records, Readiness,
                                       // availability, Watch State, watcher, store rows
    pub scan_status: Option<String>,
    pub browse_mode: BrowseMode,
    pub selected_folder: Option<PathBuf>,
    pub ui_flags: UiFlags,
}
```

| Field | Meaning |
|-------|---------|
| `selected_track` | The track selected in the UI Properties pane (view-independent). |
| `view_mode` | Which top-level View is showing: `Library`, `NowPlaying`, or `Settings`. |
| `search_query` | The current search bar text. |
| `library_paths` | The registered `LibraryPaths` value — the record-backed fact-set per root: the durable `LibraryPathRecord`s (including forgotten records), Readiness (`LibraryStatus`), latest `Availability` decision, Watch State, live watcher, and rows in the Application Store. The records are the private source; public path-keyed reads (`paths`, `readiness`, `watch_state`, `availability`) keep their signatures over it. The snapshot the availability decision came from is kept beside the decisions for Path Type suggestions, Diagnostics and Locate. Watch State is written only by `set_watch`, `set_watching_for_all`, `forget`, `retire` and `restore_forgotten`; each structural write persists records and watch states in order. |
| `scan_status` | A human-readable status/error line for the most recent scan or playback error (playback errors arrive as typed notices through the event inbox). |
| `browse_mode` | Whether the Library tool pane shows the metadata hierarchy (`Library`) or the folder tree (`Folders`). |
| `selected_folder` | The selected folder in Folders browse mode. |
| `ui_flags` | The persisted display preferences: `advanced_mode`, `appearance` (Dark, Light, System, or a High Contrast variant over either family), `close_quits_app`, `reduce_motion`, `system_notifications`, and the tool-tab layout — `left_tool_order` (default `library,smart_lists,playlists,duplicates,flagged,settings`), `left_tool_active` (default `library`), `left_tool_open` (default true) and `properties_open` (default false), stored in `app_settings` by migration 26 and committed through the Preferences frame-end diff. `smart_lists_collapsed` remains in the scalar row for compatibility but is retired from behavior: no UI reads it. There is no `show_artists_view` field, and no display toggle is declared that is not read and persisted. |

### Supporting enums

```rust
pub enum LibraryStatus {
    Idle,
    Scanning { files_found: usize },
    Scanned(usize),
    Unavailable,
    Offline,
    PendingRelocation { candidate: PathBuf },
    Conflict { detail: String },
    Failed(String),
}
pub enum BrowseMode { Library, Folders }                 // default: Library
pub enum ViewMode { Library, NowPlaying, Settings }
pub enum AppearanceMode { Dark, Light, System, DarkHighContrast, LightHighContrast } // default: Dark
pub enum WatchState { Disabled, Enabled, Warning(String) }  // default: Disabled
```

`LibraryStatus` tracks a path through its scan lifecycle and the volume-availability overlay: `Offline` is a registered root whose volume is not connected, `PendingRelocation` names the candidate mount path observed for the same volume identity, `Conflict` carries the different-volume diagnostic at the last mount path, and `Failed` carries a scan or operation failure. The Settings model renders these as readable sentences joined to the label (`Vacation Drive · not connected`, `… · connected at a different path (N:\music)`, `… · conflict: …`), never as raw variant names. `BrowseMode` and `ViewMode` select which UI is rendered. `WatchState` records whether folder watching is active, disabled by the user, or unavailable for a system reason (the `Warning` variant carries a human-readable reason); it persists in the Application Store's watch-state table and is preserved while a root is unavailable even when its watcher is stopped.

## Application Store Ports (`riff-persistence`)

The Application Store is riff's single authoritative persistent state — Library collection, Playlists, and Settings in one SQLite database. The persistence contract defines one port per section, and the adapter (`SqliteStore` in `riff-infra/src/store/sqlite.rs`) implements them over one shared, mutex-guarded connection:

- `SettingsStore` — load/save preferences: scalar settings, `library_path_records`, the legacy `library_paths` view kept in sync with active records, and watch states. `save_library_path_records` recomputes affected `tracks.path_key` values when a record's path, policy, or forgotten state changed; `recompute_track_path_keys` and `rebuild_track_path_keys` expose the same recompute/rebuild for policy changes and upgrade backfill.
- `PlaylistStore` — playlist CRUD plus `load_playlist_entries`, which returns each entry as a `PlaylistEntry { id, track, valid }` with its Library validity computed by a SQL LEFT JOIN against tracks (dangling references stay listed with `valid == false`).
- `LibraryMutationStore` — scan batches, play-history recording, the Store-only Tag Edit mutation (`apply_tag_edit`: override rows + sparse ReplayGain + effective projection and aggregate maintenance, returning `TagEditCommit::{Applied, Unchanged, TrackUnknown}`), removal by root (`remove_library_path`, selected through the indexed policy-key membership), and Clear Library. Every committed mutation that changes collection facts bumps the Library generation inside the store, so Session Projections refetch; `Unchanged` and `TrackUnknown` do not.
- `LibraryQueryStore` — all library reads: single-track lookup, bounded flat/search windows, canonical `all_track_ids()` ordering (path ascending) for Queue Fill, artist/album browsing, folder queries, smart playlists (parameterized by the relocated `LOST_GEMS_THRESHOLD`), and search counts.
- `FingerprintQueryStore` — fingerprint reads: the third session generation handle, one Track's `FingerprintRecord` or BLOB-free `FingerprintMetadata`, all or folder-scoped `FingerprintMetadata`, the matcher's keyset-paged `ready_fingerprints(algorithm_version, after, limit)` stream, and `duplicate_edges` filtered to edges whose both endpoints are `ready` and `matched = 1`.
- `FingerprintMutationStore` — `apply_fingerprint_batch` (DELETE + INSERT of each row with `matched = 0` in one transaction), `apply_match_batch` (verified edges and `matched = 1` together in one transaction), and `clear_under(root)` (policy-key membership delete returning the removed row count).
- `StoreMaintenance` — `incremental_vacuum_pages(pages)` returning `VacuumBytes` and `checkpoint_truncate()`; the clear workflow's bounded reclaim primitives.

Views never query SQLite directly: per-frame reads go through the Session Projections — the library-side projections in `riff-library/src/app/projection/` (bounded windows for the flat list and search, browsing/folder/smart-playlist/duplicate caches) and the playback-side projection in `riff-playback/src/app/projection.rs` (current Track, Up Next window, Properties pane selection). All projections invalidate on generation bumps; the frontend reaches them through the Session Views seam in `riff-backend`, which takes the `FingerprintQueryStore` as its third port and exposes `duplicate_groups(scope)` and `duplicate_coverage(scope)`.

### Fingerprint tables and derived-state lifecycle (migration 25)

Migration 25 (`025_fingerprint_schema`) adds the two derived tables:

```sql
CREATE TABLE track_fingerprints (
  path TEXT PRIMARY KEY REFERENCES tracks(path) ON DELETE CASCADE,
  algorithm_version INTEGER NOT NULL,
  duration_nanos INTEGER,
  source_len INTEGER NOT NULL,
  source_mtime_nanos INTEGER,
  status TEXT NOT NULL CHECK (status IN ('ready', 'too_short', 'unreadable')),
  fingerprint BLOB,
  error TEXT,
  matched INTEGER NOT NULL DEFAULT 0 CHECK (matched IN (0, 1)),
  computed_at_nanos INTEGER NOT NULL
);
CREATE TABLE duplicate_edges (
  track_a TEXT NOT NULL REFERENCES track_fingerprints(path) ON DELETE CASCADE,
  track_b TEXT NOT NULL REFERENCES track_fingerprints(path) ON DELETE CASCADE,
  confidence REAL NOT NULL,
  overlap_ratio REAL NOT NULL,
  PRIMARY KEY (track_a, track_b),
  CHECK (track_a < track_b)
);
```

- **Derived, rebuildable data — not user data.** `track_fingerprints` holds the compressed raw binary BLOB (from the engine's `compress_raw`, never base64 or JSON) beside the algorithm version, measured duration, source stamp (`source_len`, `source_mtime_nanos`), typed status, `matched` flag, error, and computation time. Both edge endpoints reference `track_fingerprints`, so deleting or re-fingerprinting a fingerprint row cascades its edges, and deleting a Track cascades its fingerprint and, through it, its edges.
- **Selection is explicit.** A Track is selected for fingerprinting when it has no row, its `algorithm_version` differs from the adapter's `CURRENT_ALGORITHM_VERSION`, or its stored source stamp disagrees with the file's current metadata. A current-version `ready` row with `matched = 0` is selected for matching only; a current-version `too_short` or `unreadable` row is skipped until the file changes or its data is cleared.
- **Re-fingerprinting is DELETE then INSERT, never UPDATE/UPSERT/`INSERT OR REPLACE`/`ON CONFLICT DO UPDATE`.** The batch commit removes any existing row for the path before inserting the new `matched = 0` row in the same transaction, so the edges scored against the old fingerprint cascade away and the Track starts pending matching. An in-place update would leave stale edges because the cascade never fires.
- **Matching commits atomically after a clean scan.** Verified edges are buffered until the streaming scan over every current-version ready row finishes cleanly, then commit in 10-Track batches. `apply_match_batch` upserts a batch's verified edges and sets `matched = 1` on its pending paths in one transaction, refusing the batch if a named path has no ready fingerprint. An interrupted or failed match discards its buffers and leaves the pending Tracks at `matched = 0`; the next Fingerprint Pass resumes them without decoding again. The projection reads only edges whose endpoints are ready and matched, so pending rows never leak into a group. Coverage counts current-version `ready` rows and `too_short` rows in `analyzed`, so analyzed plus failed plus pending fingerprinting reconciles with the scope total.
- **The third generation is isolated.** Every committed fingerprint mutation bumps `fingerprint_generation` exactly once and never the Library or Playlist generations, and emits no `StoreChanged` notice — a running pass's ~10-Track batches must not make Library listings and detail reads refetch. The duplicate projection observes the fingerprint generation and the Library generation for both its core metadata/edge snapshot (a Library cascade can delete fingerprint rows and edges) and its scoped groups/coverage and embedded Track rows; `SessionViews` derives all three generations from its three query ports.
- **Clear analysis data removes only one root's derived rows.** `clear_under(root)` deletes with the same indexed policy-key membership (`tracks.path_key` component boundaries under the root's stored policy) as folder reads and `remove_library_path` (the root itself or any descendant, never a byte-prefix sibling such as `music2`, and including a stored spelling that differs only by case or Unicode form on a folding volume), returns the removed fingerprint-row count, cascades incident edges through the foreign keys, and bumps the fingerprint generation only when rows were removed. The Library Path, Tracks, albums, playlists, watch state, and thumbnails are untouched; Library-side deletions (Track delete, Clear Library, removing a Library Path) cascade fingerprints and edges through the `tracks` foreign key as Library mutations and bump the Library generation, not the fingerprint generation.
- **Incremental auto-vacuum and bounded reclaim.** A fresh store sets `PRAGMA auto_vacuum = INCREMENTAL` before the first page is written (including before `journal_mode = WAL`). An existing store converts once during the first open after migration 25 with `PRAGMA auto_vacuum = INCREMENTAL; VACUUM;` in the store-open maintenance step — `VACUUM` cannot run in the migration runner's transaction — before Session Projections are wired; a conversion failure is a fatal maintenance error that leaves the intact file in place, while later opens see mode 2 and skip. After a clear commit that removed rows, the Fingerprint worker drives bounded `PRAGMA incremental_vacuum(256)` batches (at most 4096) until `pages_reclaimed == 0` or `remaining_free_pages == 0`, each call taking the store connection lock briefly, then `PRAGMA wal_checkpoint(TRUNCATE)` so the truncated pages shrink `riff.sqlite3` on disk; `VacuumBytes` reports pages, logical bytes, and remaining free pages.

## Library Paths, Volume Observation and Relocation

### Library Path records and path identity (`riff-persistence`, `riff-library`)

Migration 30 (`030_library_path_records_and_path_key`) adds `library_path_records`, backfills existing `library_paths` rows as Local records, adds `tracks.path_key TEXT NOT NULL DEFAULT ''`, creates `idx_tracks_path_key`, and marks a policy backfill pending so store open stamps the platform default. The persistence contract carries:

```rust
pub struct PathIdentityPolicy { pub case_insensitive: bool, pub unicode_normalizing: bool }
pub enum LibraryPathKind { Local, Removable, Network }
pub enum VolumeIdentitySource { CollectionMarker, StableVolumeId, RemovableLabel, NetworkIdentity, LocalPath }
pub struct LibraryPathRecord {
    pub id: String,
    pub label: String,
    pub last_mount_path: PathBuf,
    pub path_in_volume: String,
    pub kind: LibraryPathKind,
    pub identity_source: VolumeIdentitySource,
    pub identity_value: Option<String>,
    pub path_policy: PathIdentityPolicy,
    pub last_seen: Option<SystemTime>,
    pub forgotten: bool,
}
pub struct Settings {
    pub scalars: ScalarSettings,
    pub library_path_records: Vec<LibraryPathRecord>,
    pub library_paths: Vec<PathBuf>,
    pub watch_states: HashMap<PathBuf, WatchState>,
}
```

`LibraryPathRecord::local(path)` builds the Local / `LocalPath` default record; `Settings::library_paths` is kept as the active (non-forgotten) raw `last_mount_path`s in registration order for legacy callers. `PathIdentityPolicy::DEFAULT` is exact bytes (no case folding, no Unicode normalization); `bits()` packs case folding into bit 0 and Unicode normalization into bit 1.

`riff-library/src/domain/path_identity.rs` re-exports `PathIdentityPolicy` and owns the pure comparison functions: `path_key(raw, policy)` normalizes separators (`\` to `/`, repeated `/` collapsed, trailing `/` stripped except a lone `/` or drive root such as `c:/`), then applies Unicode full lowercase when `case_insensitive` and NFC when `unicode_normalizing`; `key_prefix_range`, `key_is_within` and `is_within` test component-boundary membership on keys (`m:/music2` is not inside `m:/music`); and `relocate_raw_path` replaces the matched policy-key root prefix while retaining the raw spelling below it. Raw Track paths stay authoritative for display and Store reads.

`tracks.path_key` is a derived indexed column owned by the Store, never part of the Track read columns or a second Track identity. `SqliteStore` computes it in Rust on each scan-batch upsert under the policy of the covering Library Path record (platform default outside registered roots), and `save_library_path_records` recomputes affected keys in the same transaction as a policy, path, or forgotten-state change. Store open detects migration-030 rows with an empty `path_key` and runs `rebuild_track_path_keys`; `recompute_track_path_keys` is the explicit bulk path. Folder probes, direct/subtree listings, `clear_under`, `remove_library_path`, duplicate checks, and relocation selection all use `PATH_KEY_MEMBERSHIP_SQL` / `key_prefix_range` over `idx_tracks_path_key`, not byte-prefix or raw equality comparisons.

### Volume observation (`riff-library/src/domain/volume.rs`, `infra/ports.rs`; `riff-infra/src/filesystem/volumes/`)

```rust
pub enum VolumeKind { Local, Removable, Network, Optical, Unknown }
pub struct VolumeIdentity { pub source: VolumeIdentitySource, pub value: String }
pub struct ObservedVolume {
    pub mount_path: PathBuf,
    pub kind: VolumeKind,
    pub identity: VolumeIdentity,
    pub label: Option<String>,
    pub read_only: bool,
    pub path_policy: PathIdentityPolicy,
    pub marker_id: Option<String>,
}
pub struct VolumeSnapshot { pub volumes: Vec<ObservedVolume> }
pub enum VolumeChangeEvent {
    Mounted { mount_path: PathBuf },
    Unmounted { mount_path: PathBuf },
    Replaced { mount_path: PathBuf },
}
pub trait VolumeObserver: Send + Sync {
    fn snapshot(&self) -> VolumeSnapshot;
    fn poll_changes(&self) -> Vec<VolumeChangeEvent>;
    fn write_collection_marker(&self, mount_path: &Path, marker_id: &str) -> Result<(), LibraryError>;
}
```

`VolumeIdentity` equality is `(source, value)`; `is_removable` is true only for `StableVolumeId`, `RemovableLabel` and `CollectionMarker`, never for `NetworkIdentity` or `LocalPath`. `SystemVolumeObserver` (Windows volume GUID path, macOS filesystem UUID, Linux by-uuid — reported for every volume the OS gives one for, so a drive the OS classifies as fixed still carries the stable id the user can reclassify it with; label fallback only when no stable identifier exists; network mounts as `NetworkIdentity`; neutral snapshot diff) implements the port; `FakeVolumeObserver` in `riff-library::test_support` supplies snapshots and events for higher-level tests. The observer reports facts only: it reads `<mount>/.riff-library` best-effort into `ObservedVolume::marker_id` and never writes a marker while observing; `write_collection_marker` is called only by the explicit Collection marker opt-in.

`LibraryPathRecord` also carries `marker_opt_in` (default `false`, migration 031) and `label_confirmed` (default `false`, set when the user explicitly confirms a label-only candidate). A migrated `library_path_records` table keeps its shape plus those two boolean columns (both CHECK-constrained to 0/1).

### Availability and readiness (`riff-backend/src/app/library_paths.rs`)

```rust
pub enum Availability {
    Available { mount_path: PathBuf },
    Unavailable,
    RelocationPending { candidate_path: PathBuf, identity: String },
    Conflict { detail: String },
}
```

`availability_for(record, snapshot)` and `evaluate_availability(records, snapshot)` are pure decisions: Local by observed path/existence; Removable by matching a stable `StableVolumeId` (same mount available, different mount relocation-pending, a different volume at the last mount conflict) or, when `marker_opt_in` is set, a collection marker whose file names the record id paired with a removable/optical volume carrying a real `StableVolumeId` (same mount + same stored stable id available, any other marker match a relocation candidate, never silently available across a UUID change or a copied marker, and never accepted on a non-removable or path-only volume); Network by configured `NetworkIdentity` (an identity at another mount is relocation-pending, a different identity at the configured path is a conflict) or path-only until configured. A label-only removable identity (`RemovableLabel`, no stable id) never auto-matches: the matching volume is surfaced as `RelocationPending` for explicit confirmation, `Conflict` wins when a different volume occupies the last mount, and only after the user confirms at the same mount (`label_confirmed`) does the sole volume with that label become available; two drives sharing the label stay ambiguous candidates. Forgotten records are excluded. `LibraryPaths` refreshes each active record's `path_policy` from the matching observed volume before deciding availability and persists a changed policy through `SettingsStore` (recomputing affected `tracks.path_key` rows); it applies decisions to readiness (`LibraryStatus`), watcher start/stop and its cached snapshot without a Store read in the UI, and `is_path_available` answers `RootAvailability` for scan/analysis workers. `Availability::RelocationPending` carries the candidate path and identity; the session also pins a Locate candidate until the observed volume leaves or preview/cancel clear it. A Track under a non-Available Library Path is shown with its Offline state in listings before any playback attempt.

### Relocation DTOs and Store operation (`riff-persistence/src/store.rs`; `riff-infra/src/store/relocation.rs`)

```rust
pub struct RelocationRequest {
    pub library_path_id: String,
    pub old_root: PathBuf,
    pub new_root: PathBuf,
    pub old_policy: PathIdentityPolicy,
    pub new_policy: PathIdentityPolicy,
    pub expected_identity: Option<String>,
}
pub struct PathRewrite { pub from: PathBuf, pub to: PathBuf }
pub enum RelocationCollision {
    DestinationExists { source: PathBuf, destination: PathBuf },
    DuplicateDestination { source_a: PathBuf, source_b: PathBuf, destination: PathBuf },
    RootOverlap { other_root: PathBuf, detail: String },
    PolicyReinterpretation { path_a: PathBuf, path_b: PathBuf },
}
pub struct RelocationPreview {
    pub library_path_id: String,
    pub old_root: PathBuf,
    pub new_root: PathBuf,
    pub volume_identity: Option<String>,
    pub policy: PathIdentityPolicy,
    pub rewrites: Vec<PathRewrite>,
    pub track_count: usize,
    pub playlist_entry_count: usize,
    pub fingerprint_count: usize,
    pub fidelity_count: usize,
    pub duplicate_edge_count: usize,
    pub missing_files: usize,
    pub collisions: Vec<RelocationCollision>,
}
pub struct RelocationPlan { /* request, volume_identity, exact rewrites, counts */ }
pub struct RelocationResult { pub tracks: usize, pub playlist_entries: usize, pub fingerprints: usize, pub fidelity: usize, pub duplicate_edges: usize }
```

`preview_relocation` is read-only and returns the complete rewrite map, counts, filesystem `missing_files` probe and blocking collisions (`is_confirmable` is `collisions.is_empty()`). `commit_relocation` runs as one immediate transaction with `PRAGMA defer_foreign_keys = ON` and a temporary-path staging pass; it re-runs selection inside the transaction and refuses a stale plan, changed record root/policy/identity, changed candidate volume, or any collision. It rewrites `tracks`, `playlist_entries`, `track_fingerprints`, `track_fidelity`, and `duplicate_edges` (canonical endpoint order), plus the Library Path record, its legacy path row and Watch State, preserving every non-path fact and bumping the Library, Playlist, Fingerprint and Fidelity generations once. Thumbnails are not Store facts and may miss and rebuild. See ADR 0025.

## Port Traits (`riff-playback`, `riff-library`, `riff-persistence`)

Each crate defines the contracts that `riff-infra` implements. These traits are the seam that keeps external crates out of the slices.

```rust
// riff-playback/src/infra/ports.rs
pub type DecoderFactory = Box<dyn Fn() -> Box<dyn AudioDecoder> + Send>;

pub trait AudioDecoder: Send {
    fn source_path(&self) -> &Path;
    fn init(&mut self, path: &Path) -> Result<AudioFormatInfo, PlaybackError>;
    fn next_frames(&mut self, buf: &mut [f32]) -> Option<usize>; // None at EOF
    fn seek(&mut self, position: Duration) -> Duration;          // returns actual position
    fn duration(&self) -> Option<Duration>;
}

pub trait AudioOutput: Send {
    fn start(&mut self, format: AudioFormatInfo) -> Result<(), PlaybackError>;
    fn write(&mut self, samples: &[f32]) -> usize;
    fn stop(&mut self);
    fn set_volume(&mut self, volume: f32);
    fn latency(&self) -> u32;
}
```

```rust
// riff-library/src/infra/ports.rs (re-exported through app/traits.rs)
pub trait MetadataReader: Send + Sync {
    fn read_all(
        &self,
        path: &Path,
    ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError>;
    fn read_cover_source(&self, path: &Path) -> Result<CoverSource, LibraryError>;
}

pub trait MetadataWriter: Send + Sync {
    fn write_tags(&self, path: &Path, edit: &TagEdit) -> Result<(), LibraryError>;
}

pub trait CoverLoader: Send + Sync {
    fn load_cover(
        &self,
        source: &CoverSource,
        size: RequestedSize,
    ) -> Result<Option<DecodedCover>, LibraryError>;
}

pub trait FilesystemWatch: Send {
    fn watch(&mut self, path: &Path) -> Result<(), LibraryError>;
    fn unwatch(&mut self, path: &Path) -> Result<(), LibraryError>;
    // ...
}

pub trait AudioFingerprinter: Send + Sync {
    fn fingerprint_track(&self, path: &Path) -> Result<FingerprintOutcome, LibraryError>;
    fn compress_fingerprint(&self, raw: &[u32]) -> Result<Vec<u8>, LibraryError>;
    fn decompress_fingerprint(&self, compressed: &[u8]) -> Result<Vec<u32>, LibraryError>;
}
```

Two supporting data types cross these traits — `AudioFormatInfo` (`sample_rate`, `channels`) and `DecodedCover` (`rgba`, `width`, `height`), alongside the `RequestedSize` (`width`, `height`) box a cover is decoded to fit. The fingerprint port carries `FingerprintOutcome::{Ready(TrackFingerprint), TooShort { duration }, Unreadable { reason }}`, where `TrackFingerprint` holds the raw `u32` sub-fingerprints, the compressed BLOB bytes, the measured duration, and the algorithm version. The port never exposes an engine type: the engine stays in `riff-infra`'s adapter, and matching/blocking score the raw sequence in `riff-library`.

The concrete implementations — `SymphoniaDecoder`, `CpalAudioOutput`, `LoftyMetadataReader`, `LoftyMetadataWriter`, `ImageCoverLoader`, `AudioFileScanner`, `FilesystemWatcher`, `ChromaprintFingerprinter`, and `SqliteStore` — all live in `riff-infra`. `CpalAudioOutput` additionally exposes the richer surface the engine port maps onto (`initialize`/`start`, which owns the device-default-rate fallback, `clear_buffer`, `set_replaygain`, `effective_sample_rate`). The shared `WorkBudget` and `CancelToken` tree (`riff-load-balancer/src/app/work_budget.rs`, `riff-load-balancer/src/app/cancel_token.rs`) are not ports either: the Composition Root mints one of each, seeds the budget from the persisted Background load profile, and threads clones into the scan and analysis services so every background job draws from one permit pool and cancels through one token tree.

`MetadataWriter::write_tags` is the explicit Tag Export path and is never called by Tag Edit or any analysis pass. `TagEdit` and `ReplayGainTags` are pure persistence-boundary DTOs in `riff-persistence::tag_edit` and are re-exported through the historical trait paths.

The Library Path and gating contracts add two more traits in `riff-library/src/infra/ports.rs`: `VolumeObserver` (`snapshot` and `poll_changes` over the neutral `domain::volume` types, plus the opt-in `write_collection_marker`, implemented by `SystemVolumeObserver` and the test fake) and `RootAvailability` (`is_path_available(&Path) -> bool`, with `AlwaysAvailable` as the permissive default and `LibraryRootAvailability` in `riff-backend` reading the live Library Session). `RelocationPreviewStore` is a persistence port, not a slice-to-infrastructure port, implemented by `SqliteStore` in `riff-infra/src/store/relocation.rs`. `LibraryRootAvailability` takes the Library Session lock only for the availability lookup; workers never hold that lock across scan or analysis work. Relocation preview and confirmation run on `RelocationWorker` (`riff-backend/src/app/relocation_service.rs`) off the UI thread: the worker builds the request/validates under the Library Session lock, drops it before the Store preview/commit, and re-locks only to apply the committed session state.

## See also

- [./architecture.md](./architecture.md) — the layer rules that constrain these types.
