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

Tag data read from the file. Every field is optional. Helper methods provide display fallbacks: `display_title` falls back to the file stem (underscores replaced with spaces), `display_artist` to `"Unknown Artist"`, `display_album` to `"Unknown Album"`, and `display_album_artist` to the track artist. `search_text` lowercases title, artist, album, and album artist into a single searchable string.

The four `ReplayGain` fields are stored facts, imported from a file's tags when the Track is first cataloged and never re-imported by a rescan. Track gain and track peak drive playback leveling when it is enabled; the album pair is shared by every Track of the Album. They are not part of `TagEdit` — the inline editor's ReplayGain rows commit them through their own Store write — and they are never written back to a file except by an explicit Tag Export.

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
    pub library_paths: LibraryPaths,   // the fact-set module: path, Readiness,
                                       // Watch State, watcher, store rows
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
| `library_paths` | The registered `LibraryPaths` value — one fact-set per root: the path, its Readiness, its Watch State, its live watcher, and its rows in the Application Store. The three collections are its private fields; the module's operations are the only way in. Readiness is written through `report_readiness` and read through `readiness`; Watch State is written only by `set_watch`, `set_watching_for_all`, and `retire`, each persisting the whole map in one write. |
| `scan_status` | A human-readable status/error line for the most recent scan or playback error (playback errors arrive as typed notices through the event inbox). |
| `browse_mode` | Whether the Library tool pane shows the metadata hierarchy (`Library`) or the folder tree (`Folders`). |
| `selected_folder` | The selected folder in Folders browse mode. |
| `ui_flags` | The persisted display preferences: `advanced_mode`, `appearance` (Dark, Light, System, or a High Contrast variant over either family), `close_quits_app`, `reduce_motion`, `system_notifications`, and the tool-tab layout — `left_tool_order` (default `library,smart_lists,playlists,duplicates,flagged,settings`), `left_tool_active` (default `library`), `left_tool_open` (default true) and `properties_open` (default false), stored in `app_settings` by migration 26 and committed through the Preferences frame-end diff. `smart_lists_collapsed` remains in the scalar row for compatibility but is retired from behavior: no UI reads it. There is no `show_artists_view` field, and no display toggle is declared that is not read and persisted. |

### Supporting enums

```rust
pub enum LibraryStatus { Idle, Scanning { files_found: usize }, Scanned(usize), Unavailable }
pub enum BrowseMode { Library, Folders }                 // default: Library
pub enum ViewMode { Library, NowPlaying, Settings }
pub enum AppearanceMode { Dark, Light, System, DarkHighContrast, LightHighContrast } // default: Dark
pub enum WatchState { Disabled, Enabled, Warning(String) }  // default: Disabled
```

`LibraryStatus` tracks a path through its scan lifecycle. `BrowseMode` and `ViewMode` select which UI is rendered. `WatchState` records whether folder watching is active, disabled by the user, or unavailable for a system reason (the `Warning` variant carries a human-readable reason); it persists in the Application Store's watch-state table.

## Application Store Ports (`riff-persistence`)

The Application Store is riff's single authoritative persistent state — Library collection, Playlists, and Settings in one SQLite database. The persistence contract defines one port per section, and the adapter (`SqliteStore` in `riff-infra/src/store/sqlite.rs`) implements them over one shared, mutex-guarded connection:

- `SettingsStore` — load/save preferences: scalar settings, library paths, watch states.
- `PlaylistStore` — playlist CRUD plus `load_playlist_entries`, which returns each entry as a `PlaylistEntry { id, track, valid }` with its Library validity computed by a SQL LEFT JOIN against tracks (dangling references stay listed with `valid == false`).
- `LibraryMutationStore` — scan batches, play-history recording, targeted tag refresh, removal by root, and Clear Library. Every committed mutation bumps the Library generation inside the store, so Session Projections refetch.
- `LibraryQueryStore` — all library reads: single-track lookup, bounded flat/search windows, canonical `all_track_ids()` ordering (path ascending) for Queue Fill, artist/album browsing, folder queries, smart playlists (parameterized by the relocated `LOST_GEMS_THRESHOLD`), and search counts.
- `FingerprintQueryStore` — fingerprint reads: the third session generation handle, one Track's `FingerprintRecord` or BLOB-free `FingerprintMetadata`, all or folder-scoped `FingerprintMetadata`, the matcher's keyset-paged `ready_fingerprints(algorithm_version, after, limit)` stream, and `duplicate_edges` filtered to edges whose both endpoints are `ready` and `matched = 1`.
- `FingerprintMutationStore` — `apply_fingerprint_batch` (DELETE + INSERT of each row with `matched = 0` in one transaction), `apply_match_batch` (verified edges and `matched = 1` together in one transaction), and `clear_under(root)` (folder-prefix delete returning the removed row count).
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
- **Clear analysis data removes only one root's derived rows.** `clear_under(root)` deletes with the same `FOLDER_PREFIX_SQL` membership as folder reads and `remove_library_path` (the root itself or any descendant, never a byte-prefix sibling such as `music2`), returns the removed fingerprint-row count, cascades incident edges through the foreign keys, and bumps the fingerprint generation only when rows were removed. The Library Path, Tracks, albums, playlists, watch state, and thumbnails are untouched; Library-side deletions (Track delete, Clear Library, removing a Library Path) cascade fingerprints and edges through the `tracks` foreign key as Library mutations and bump the Library generation, not the fingerprint generation.
- **Incremental auto-vacuum and bounded reclaim.** A fresh store sets `PRAGMA auto_vacuum = INCREMENTAL` before the first page is written (including before `journal_mode = WAL`). An existing store converts once during the first open after migration 25 with `PRAGMA auto_vacuum = INCREMENTAL; VACUUM;` in the store-open maintenance step — `VACUUM` cannot run in the migration runner's transaction — before Session Projections are wired; a conversion failure is a fatal maintenance error that leaves the intact file in place, while later opens see mode 2 and skip. After a clear commit that removed rows, the Fingerprint worker drives bounded `PRAGMA incremental_vacuum(256)` batches (at most 4096) until `pages_reclaimed == 0` or `remaining_free_pages == 0`, each call taking the store connection lock briefly, then `PRAGMA wal_checkpoint(TRUNCATE)` so the truncated pages shrink `riff.sqlite3` on disk; `VacuumBytes` reports pages, logical bytes, and remaining free pages.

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

The concrete implementations — `SymphoniaDecoder`, `CpalAudioOutput`, `LoftyMetadataReader`, `LoftyMetadataWriter`, `ImageCoverLoader`, `AudioFileScanner`, `FilesystemWatcher`, `ChromaprintFingerprinter`, and `SqliteStore` — all live in `riff-infra`. `CpalAudioOutput` additionally exposes the richer surface the engine port maps onto (`initialize`/`start`, which owns the device-default-rate fallback, `clear_buffer`, `set_replaygain`, `effective_sample_rate`). The shared `DecodeLane` (`riff-library/src/app/decode_lane.rs`) is not a port: the Composition Root mints one `Arc<Mutex<()>>`-backed handle and passes a clone to the ReplayGain Pass and Fingerprint Pass services so only one library-wide decode runs at a time.

## See also

- [./architecture.md](./architecture.md) — the layer rules that constrain these types.
