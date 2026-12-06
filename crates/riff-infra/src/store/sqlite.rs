//! The `SQLite` `Application Store`.
//!
//! riff's single authoritative persistent state lives in one embedded `SQLite`
//! database. This module owns opening the database file, configuring the
//! connection for durability, and running the embedded, checksummed migration
//! set. Each migration's expected checksum is *derived from that migration's
//! own SQL text* (see [`Migration::checksum`]), so editing a shipped migration
//! changes what an already-migrated store is expected to have recorded instead
//! of diverging silently — and there is no literal anywhere to mistype.
//!
//! Open failures are split into two answers. An **integrity signal** (a store
//! whose recorded migration state is not this build's) refuses to open and
//! leaves the file exactly as it was; a genuinely **corrupt** store is renamed
//! aside and rebuilt fresh. Both surface as clear [`StoreError`]s rather than
//! silent fallbacks.

use crossbeam_channel::Sender;
use riff_persistence::errors::StoreError;
use riff_persistence::field_catalog::ValueType;
use riff_persistence::playlist::{Playlist, PlaylistId};
use riff_persistence::store::{
    CustomSmartPlaylist, FullScanSummary, LOST_GEMS_THRESHOLD, LibraryCounts, LibraryMutationStore,
    LibraryQueryStore, Page, PlaylistEntry, PlaylistStore, RuleTree, ScalarSettings, Settings,
    SettingsStore, SmartPlaylistTree, SortDirection, StoreChanged, StoreGeneration,
    StoreMigrations, TrackListOrder, WatchState,
};
use riff_persistence::sync::MutexExt;
use riff_persistence::track::{
    Album, Artist, GenreCount, SmartPlaylistKind, Track, TrackId, TrackMetadata,
};
use rusqlite::{Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::field_columns::{is_genre_set, picker_column};
use super::rule_sql::{self, Bound, Predicate};

/// A migration is an ordered schema step with a stable identity and content
/// checksum so accidental edits are detected instead of silently applied.
#[derive(Clone, Copy)]
pub struct Migration {
    /// The monotone schema version recorded in `schema_migrations`.
    pub version: i64,
    /// The migration's stable name, recorded beside its version.
    pub name: &'static str,
    /// The SQL this migration applies: the sole source of its checksum.
    pub sql: &'static str,
}

impl Migration {
    /// This migration's content checksum: lowercase hex `SHA-256` of its own
    /// [`sql`](Self::sql), after the normalisation `normalize_migration_sql`
    /// documents. Derived, never typed, so there is nowhere left to write a
    /// placeholder.
    #[must_use]
    pub fn checksum(&self) -> String {
        migration_checksum(self.sql)
    }
}

/// The embedded migration set: the ordered schema history this build carries,
/// and the facts every `schema_migrations` row is checked against. Exposed
/// read-only so the adapter's own store suite can assert that each recorded
/// checksum really is the digest of the SQL it belongs to — the same way
/// [`SqliteStore::with_connection`] exposes the connection for tests.
#[must_use]
pub fn embedded_migrations() -> &'static [Migration] {
    MIGRATIONS
}

/// Normalise a migration's SQL before it is hashed, so the digest is a fact
/// about the SQL rather than about the platform it was checked out on:
///
/// 1. `CRLF` and lone `CR` line endings become `LF` (a Windows checkout must
///    not re-derive every digest in the set).
/// 2. Trailing whitespace is stripped from every line (a re-indented
///    continuation, or an editor that trims, must not either).
/// 3. Leading and trailing blank lines are dropped, and exactly one trailing
///    `LF` is appended, so a multi-line literal and a `concat!` of the same
///    statements hash alike.
///
/// Leading whitespace is deliberately preserved: re-indenting a migration *is*
/// an edit to a shipped migration, and the guard is here to see edits.
fn normalize_migration_sql(sql: &str) -> String {
    let unified = sql.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = unified.split('\n').map(str::trim_end).collect();
    let first = lines
        .iter()
        .position(|line| !line.is_empty())
        .unwrap_or(lines.len());
    let last = lines
        .iter()
        .rposition(|line| !line.is_empty())
        .map_or(first, |index| index + 1);
    let mut normalized = lines[first..last].join("\n");
    normalized.push('\n');
    normalized
}

/// A migration's expected digest: `SHA-256` over its normalised SQL text,
/// encoded as lowercase hexadecimal, two characters per byte, most-significant
/// nibble first — 64 characters for `SHA-256`.
fn migration_checksum(sql: &str) -> String {
    use sha2::Digest as _;

    const HEX: &[u8; 16] = b"0123456789abcdef";
    sha2::Sha256::digest(normalize_migration_sql(sql).as_bytes())
        .iter()
        .flat_map(|byte| [HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 0x0f)]])
        .map(char::from)
        .collect()
}

/// Embedded, ordered, checksummed migrations. Append-only once shipped: a
/// migration's checksum is derived from its own `sql`, so editing a shipped
/// entry changes what an already-migrated store is expected to have recorded,
/// and that store refuses to open with a clear error instead of silently
/// diverging. Nothing here is typed twice, so a digest cannot be edited
/// without also editing the SQL it describes.
const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "001_initial_schema",
        sql: "CREATE TABLE IF NOT EXISTS store_metadata (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
          );",
    },
    Migration {
        version: 2,
        name: "002_settings_typed_tables",
        // Typed Settings tables: a single-row scalar table plus explicit
        // library-path and watch-state tables (no opaque blobs). The scalar
        // row is seeded here so reads never have to special-case "missing".
        sql: "CREATE TABLE app_settings (
          id INTEGER PRIMARY KEY CHECK (id = 1),
          volume REAL,
          advanced_mode INTEGER NOT NULL DEFAULT 0 CHECK (advanced_mode IN (0, 1)),
          high_contrast INTEGER NOT NULL DEFAULT 0 CHECK (high_contrast IN (0, 1)),
          replaygain_enabled INTEGER NOT NULL DEFAULT 0 CHECK (replaygain_enabled IN (0, 1))
        );
        INSERT INTO app_settings (id) VALUES (1);

        CREATE TABLE library_paths (
          path TEXT PRIMARY KEY
        );

        CREATE TABLE watch_states (
          path TEXT PRIMARY KEY,
          state TEXT NOT NULL CHECK (state IN ('disabled', 'enabled', 'warning')),
          warning_message TEXT
        );",
    },
    Migration {
        version: 3,
        name: "003_playlists",
        // Playlists are user data in the Application Store. Entries carry
        // NO enforced link to tracks: dangling references are valid product
        // behavior validated at read time. Deleting a playlist cascades to
        // its entries.
        sql: "CREATE TABLE playlists (
          id TEXT PRIMARY KEY,
          name TEXT NOT NULL,
          created_at INTEGER NOT NULL
        );

        CREATE TABLE playlist_entries (
          playlist_id TEXT NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
          position INTEGER NOT NULL,
          track_id TEXT NOT NULL,
          PRIMARY KEY (playlist_id, position)
        );",
    },
    Migration {
        version: 4,
        name: "004_library_collection",
        // The Library collection becomes store-resident (ticket 05). Strict
        // foreign keys chain tracks → albums → artists; album identity is
        // `(album artist, title)`. Raw nullable metadata columns preserve
        // exact domain round-trips while the *_key columns carry the resolved
        // display fallbacks the FK chain and grouping need. `search_text` is
        // derived Rust-lowercased at write time for exact substring-search
        // parity with the former in-memory implementation.
        sql: "CREATE TABLE artists (
          name TEXT PRIMARY KEY
        );

        CREATE TABLE albums (
          album_artist TEXT NOT NULL,
          title TEXT NOT NULL,
          year INTEGER,
          genre TEXT,
          PRIMARY KEY (album_artist, title),
          FOREIGN KEY (album_artist) REFERENCES artists(name)
        );

        CREATE TABLE tracks (
          path TEXT PRIMARY KEY,
          title TEXT,
          artist TEXT,
          album TEXT,
          album_artist TEXT,
          track_number INTEGER,
          disc_number INTEGER,
          genre TEXT,
          year INTEGER,
          composer TEXT,
          comment TEXT,
          replaygain_track_gain REAL,
          replaygain_track_peak REAL,
          duration_nanos INTEGER,
          sample_rate INTEGER,
          channels INTEGER,
          play_count INTEGER NOT NULL DEFAULT 0 CHECK (play_count >= 0),
          last_played_nanos INTEGER,
          date_added_nanos INTEGER,
          search_text TEXT NOT NULL,
          album_artist_key TEXT NOT NULL,
          album_title_key TEXT NOT NULL,
          FOREIGN KEY (album_artist_key, album_title_key)
            REFERENCES albums(album_artist, title)
        );",
    },
    Migration {
        version: 5,
        name: "005_playback_prefs",
        // Shuffle and repeat round-trip through the scalar settings row so
        // the player-bar toggles survive restarts. repeat_mode encodes the
        // cycle 0 = off, 1 = all, 2 = one (see `ScalarSettings`).
        sql: "ALTER TABLE app_settings
          ADD COLUMN shuffle INTEGER NOT NULL DEFAULT 0 CHECK (shuffle IN (0, 1));
        ALTER TABLE app_settings
          ADD COLUMN repeat_mode INTEGER NOT NULL DEFAULT 0 CHECK (repeat_mode IN (0, 1, 2));",
    },
    Migration {
        version: 6,
        name: "006_track_favorites",
        // The per-track favorite flag (design-handoff issue 03): a user
        // fact stored directly on the track row, so removing or clearing
        // the Library deletes the flag with the row — favorites can never
        // dangle. The scan/tag upserts list columns explicitly and leave
        // this one untouched, so rescans preserve it like play history.
        sql: "ALTER TABLE tracks
          ADD COLUMN favorite INTEGER NOT NULL DEFAULT 0 CHECK (favorite IN (0, 1));",
    },
    Migration {
        version: 7,
        name: "007_browser_layout",
        // The library browser column's render mode (design-handoff issue
        // 06): the top bar's list/grid toggle persists here so the choice
        // survives restarts. 0 = list, 1 = grid.
        sql: "ALTER TABLE app_settings
          ADD COLUMN browser_layout INTEGER NOT NULL DEFAULT 0 CHECK (browser_layout IN (0, 1));",
    },
    Migration {
        version: 8,
        name: "008_library_scan_prefs",
        // The Library Scan preferences (design-handoff issue 12): hidden-file
        // skipping, the enabled audio formats (a comma-joined extension list
        // — extensions never contain commas — seeded to every format the
        // scanner has always indexed), embedded-artwork reading, and the
        // missing-artwork strategy. Defaults mirror the scanner's historical
        // behavior so existing stores keep scanning exactly as before.
        sql: "ALTER TABLE app_settings
          ADD COLUMN skip_hidden_files INTEGER NOT NULL DEFAULT 1 CHECK (skip_hidden_files IN (0, 1));
        ALTER TABLE app_settings
          ADD COLUMN scan_formats TEXT NOT NULL DEFAULT 'mp3,m4a,aac,opus,ogg,flac,wav';
        ALTER TABLE app_settings
          ADD COLUMN read_embedded_artwork INTEGER NOT NULL DEFAULT 1 CHECK (read_embedded_artwork IN (0, 1));
        ALTER TABLE app_settings
          ADD COLUMN missing_artwork_strategy TEXT NOT NULL DEFAULT 'generated_colour'
            CHECK (missing_artwork_strategy IN ('generated_colour'));",
    },
    Migration {
        version: 9,
        name: "009_smart_lists_collapsed",
        // The Smart Lists sidebar section's collapse toggle (persistent UI
        // preference): folded away means the section header shows only.
        // Mirrors the other scalar boolean display prefs; default 0 keeps
        // existing stores expanded.
        sql: "ALTER TABLE app_settings
          ADD COLUMN smart_lists_collapsed INTEGER NOT NULL DEFAULT 0 CHECK (smart_lists_collapsed IN (0, 1));",
    },
    Migration {
        version: 10,
        name: "010_drop_missing_artwork_strategy",
        // The missing-artwork strategy setting is removed (the generated
        // colour placeholder was dropped with the feature). SQLite refuses to
        // DROP a column used by a CHECK constraint, so the settings row is
        // rebuilt without the column; every other scalar carries over as-is.
        sql: "CREATE TABLE app_settings_new (
          id INTEGER PRIMARY KEY CHECK (id = 1),
          volume REAL,
          advanced_mode INTEGER NOT NULL DEFAULT 0 CHECK (advanced_mode IN (0, 1)),
          high_contrast INTEGER NOT NULL DEFAULT 0 CHECK (high_contrast IN (0, 1)),
          replaygain_enabled INTEGER NOT NULL DEFAULT 0 CHECK (replaygain_enabled IN (0, 1)),
          shuffle INTEGER NOT NULL DEFAULT 0 CHECK (shuffle IN (0, 1)),
          repeat_mode INTEGER NOT NULL DEFAULT 0 CHECK (repeat_mode IN (0, 1, 2)),
          browser_layout INTEGER NOT NULL DEFAULT 0 CHECK (browser_layout IN (0, 1)),
          skip_hidden_files INTEGER NOT NULL DEFAULT 1 CHECK (skip_hidden_files IN (0, 1)),
          scan_formats TEXT NOT NULL DEFAULT 'mp3,m4a,aac,opus,ogg,flac,wav',
          read_embedded_artwork INTEGER NOT NULL DEFAULT 1 CHECK (read_embedded_artwork IN (0, 1)),
          smart_lists_collapsed INTEGER NOT NULL DEFAULT 0 CHECK (smart_lists_collapsed IN (0, 1))
        );
        INSERT INTO app_settings_new (
          id, volume, advanced_mode, high_contrast, replaygain_enabled,
          shuffle, repeat_mode, browser_layout, skip_hidden_files, scan_formats,
          read_embedded_artwork, smart_lists_collapsed
        )
        SELECT
          id, volume, advanced_mode, high_contrast, replaygain_enabled,
          shuffle, repeat_mode, browser_layout, skip_hidden_files, scan_formats,
          read_embedded_artwork, smart_lists_collapsed
        FROM app_settings;
        DROP TABLE app_settings;
        ALTER TABLE app_settings_new RENAME TO app_settings;",
    },
    Migration {
        version: 11,
        name: "011_entity_search_keys",
        // Write-time-lowercased key columns on the entity tables
        // (`artists.name_lower`, `albums.album_artist_lower` /
        // `albums.title_lower`) so entity *name* matching can be
        // case-insensitive: SQLite's `instr` is case-sensitive, and the
        // tracks' derived `search_text` is the same write-time-lowercase
        // precedent. Scans/tag-edits write the Rust-lowercased value (which
        // folds non-Latin correctly); the SQL backfill here covers rows that
        // predate the migration (ASCII folding only — a rescan refreshes
        // non-Latin rows, the same contract as `search_text`).
        sql: "ALTER TABLE artists ADD COLUMN name_lower TEXT NOT NULL DEFAULT ''; \
              ALTER TABLE albums ADD COLUMN album_artist_lower TEXT NOT NULL DEFAULT ''; \
              ALTER TABLE albums ADD COLUMN title_lower TEXT NOT NULL DEFAULT ''; \
              UPDATE artists SET name_lower = lower(name); \
              UPDATE albums SET album_artist_lower = lower(album_artist); \
              UPDATE albums SET title_lower = lower(title);",
    },
    Migration {
        version: 12,
        name: "012_retire_browser_layout",
        // The list/grid browser layout is retired end-to-end: the browser
        // column renders as a list only, so the persisted choice is deleted
        // with the concept. SQLite refuses to DROP a column used by a CHECK
        // constraint, so the settings row is rebuilt without the column —
        // the same precedent as migration 010. Every other scalar carries
        // over untouched; a store that previously had grid engaged opens on
        // the now-permanent list.
        sql: "CREATE TABLE app_settings_new (
          id INTEGER PRIMARY KEY CHECK (id = 1),
          volume REAL,
          advanced_mode INTEGER NOT NULL DEFAULT 0 CHECK (advanced_mode IN (0, 1)),
          high_contrast INTEGER NOT NULL DEFAULT 0 CHECK (high_contrast IN (0, 1)),
          replaygain_enabled INTEGER NOT NULL DEFAULT 0 CHECK (replaygain_enabled IN (0, 1)),
          shuffle INTEGER NOT NULL DEFAULT 0 CHECK (shuffle IN (0, 1)),
          repeat_mode INTEGER NOT NULL DEFAULT 0 CHECK (repeat_mode IN (0, 1, 2)),
          skip_hidden_files INTEGER NOT NULL DEFAULT 1 CHECK (skip_hidden_files IN (0, 1)),
          scan_formats TEXT NOT NULL DEFAULT 'mp3,m4a,aac,opus,ogg,flac,wav',
          read_embedded_artwork INTEGER NOT NULL DEFAULT 1 CHECK (read_embedded_artwork IN (0, 1)),
          smart_lists_collapsed INTEGER NOT NULL DEFAULT 0 CHECK (smart_lists_collapsed IN (0, 1))
        );
        INSERT INTO app_settings_new (
          id, volume, advanced_mode, high_contrast, replaygain_enabled,
          shuffle, repeat_mode, skip_hidden_files, scan_formats,
          read_embedded_artwork, smart_lists_collapsed
        )
        SELECT
          id, volume, advanced_mode, high_contrast, replaygain_enabled,
          shuffle, repeat_mode, skip_hidden_files, scan_formats,
          read_embedded_artwork, smart_lists_collapsed
        FROM app_settings;
        DROP TABLE app_settings;
        ALTER TABLE app_settings_new RENAME TO app_settings;",
    },
    Migration {
        version: 13,
        name: "013_close_quits_app",
        // The custom title-bar close button's behavior becomes a persisted
        // preference: `0` (default) keeps the historical minimize-to-tray, `1`
        // makes the button quit the app. Same add-a-boolean precedent as
        // migration 009; default 0 preserves existing stores' behavior.
        sql: "ALTER TABLE app_settings
          ADD COLUMN close_quits_app INTEGER NOT NULL DEFAULT 0 CHECK (close_quits_app IN (0, 1));",
    },
    Migration {
        version: 14,
        name: "014_replaygain_album_gain",
        // The `REPLAYGAIN_ALBUM_GAIN` a file carries becomes a stored fact.
        // Nullable `REAL` with no default and no table rebuild — the same
        // add-a-column precedent as migration 004, so an existing store pays
        // nothing and every pre-existing row reads back as `None` until the
        // metadata-version backfill (migration 015) re-reads it.
        sql: "ALTER TABLE tracks
          ADD COLUMN replaygain_album_gain REAL;",
    },
    Migration {
        version: 15,
        name: "015_metadata_version",
        // Which `METADATA_VERSION` this store's metadata was written under.
        // `DEFAULT 0` is the point: every existing store — and every fresh
        // one — opens behind the binary, so the next completed scan re-reads
        // each known Track once (picking up columns like migration 014's) and
        // stamps the version forward. Not a user preference, so it is read
        // and written only through the Library store ports, never Settings.
        sql: "ALTER TABLE app_settings
          ADD COLUMN metadata_version INTEGER NOT NULL DEFAULT 0;",
    },
    Migration {
        version: 16,
        name: "016_replaygain_album_peak",
        // The `REPLAYGAIN_ALBUM_PEAK` a file carries becomes a stored fact,
        // the peak counterpart of migration 014's album gain. Nullable
        // `REAL` with no default and no table rebuild — the same
        // add-a-column precedent, so an existing store pays nothing and the
        // metadata-version re-read backfills it.
        sql: "ALTER TABLE tracks
          ADD COLUMN replaygain_album_peak REAL;",
    },
    Migration {
        version: 17,
        name: "017_replaygain_mode",
        // The `ReplayGain Mode` becomes a persisted preference: `0` (default)
        // keeps the historical Track leveling, `1` applies the Album pair.
        // Same add-a-boolean precedent as migrations 009/013; default 0
        // preserves existing stores' behavior.
        sql: "ALTER TABLE app_settings
          ADD COLUMN replaygain_mode INTEGER NOT NULL DEFAULT 0 CHECK (replaygain_mode IN (0, 1));",
    },
    Migration {
        version: 18,
        name: "018_replaygain_pass_prefs",
        // The library-wide `ReplayGain` Pass's Settings gating: which value
        // kinds it writes, on demand and after every Library Scan. Two
        // booleans, both default 0 — a scan's behavior is unchanged until the
        // listener opts in. Force is deliberately not persisted: an automatic
        // pass never redoes finished work.
        sql: "ALTER TABLE app_settings
          ADD COLUMN replaygain_pass_track INTEGER NOT NULL DEFAULT 0 CHECK (replaygain_pass_track IN (0, 1));
        ALTER TABLE app_settings
          ADD COLUMN replaygain_pass_album INTEGER NOT NULL DEFAULT 0 CHECK (replaygain_pass_album IN (0, 1));",
    },
    Migration {
        version: 19,
        name: "019_reduce_motion",
        // Reduce Motion becomes a persisted accessibility preference: `0`
        // (the default) leaves non-essential UI motion as it is, `1` asks for
        // it to be suppressed. Same add-a-boolean precedent as migrations
        // 009/013/017; default 0 preserves existing stores' behavior.
        sql: "ALTER TABLE app_settings
          ADD COLUMN reduce_motion INTEGER NOT NULL DEFAULT 0 CHECK (reduce_motion IN (0, 1));",
    },
    Migration {
        version: 20,
        name: "020_smart_playlist_rule_tables",
        // Custom Smart Playlist `Rule` trees become store-resident collection
        // data: one row per Rule and one per Rule Box, in three typed tables.
        // No packed serialised blob — the same "no opaque blobs for user
        // data" stance migration 002 took when it replaced the settings bag.
        //
        // Deletion is cascade-only, including the self-referential cascade
        // from a box to its child boxes, so deleting a playlist takes its
        // whole tree with it and leaves nothing orphaned. `position` is one
        // numbering shared by the boxes and the rules that are siblings under
        // one parent, which is what lets the editor draw a single interleaved
        // list; the save path renumbers wholesale, so there is no gap
        // management and no uniqueness constraint on it.
        //
        // `name UNIQUE` is a same-case backstop and must not be read as the
        // rule. A name identifies a sidebar row, and the sidebar spans two
        // tables with a case-insensitive identity, so the real constraint —
        // one name across `playlists` and `smart_playlists`, compared trimmed
        // and folded with Rust's full Unicode lowercase — cannot be expressed
        // by any single table constraint at all; it lives in the store's
        // mutation path. This UNIQUE only stops an exact-spelling duplicate
        // of a Smart Playlist name from arriving through some path that
        // skipped that check.
        //
        // Two invariants the draft places on the save transaction, not on
        // SQL, deliberately left un-enforced here: a playlist has exactly one
        // parentless Root Box (a partial unique index over `parent_id IS NULL`
        // would fight the cascade-driven rewrite the save performs), and
        // `value` is NULL only for the `is_missing` operator (a cross-column
        // CHECK cannot see the operator's meaning, and the draft does not
        // carry one). The `field_id` / `operator_id` lists are the union of
        // the Rust rule catalog's legal ids and must move with it; there is no
        // `is_not_missing` operator because `negated` already inverts a test.
        //
        // No new indexes, and that is a decision rather than an oversight:
        // every Rule predicate is a rowid scan at this size, and indexing the
        // tree is its own deferred ticket (like the large-library pagination
        // follow-up). Tables only — no column is backfilled and
        // `METADATA_VERSION` does not move, because the design reads nothing
        // back out of audio files for this.
        sql: "CREATE TABLE smart_playlists (
          id          TEXT PRIMARY KEY,
          name        TEXT NOT NULL UNIQUE,
          created_at  INTEGER NOT NULL
        );

        CREATE TABLE smart_rule_boxes (
          id          TEXT PRIMARY KEY,
          playlist_id TEXT NOT NULL REFERENCES smart_playlists(id) ON DELETE CASCADE,
          parent_id   TEXT REFERENCES smart_rule_boxes(id) ON DELETE CASCADE,
          combine     TEXT NOT NULL CHECK (combine IN ('all', 'any')),
          position    INTEGER NOT NULL
        );

        CREATE TABLE smart_rules (
          id          TEXT PRIMARY KEY,
          box_id      TEXT NOT NULL REFERENCES smart_rule_boxes(id) ON DELETE CASCADE,
          field_id    TEXT NOT NULL CHECK (field_id IN ('genre','artist','album_artist',
                        'album','title','composer','comment','year','duration','play_count',
                        'last_played','date_added','favorite','sample_rate','channels','lossless')),
          operator_id TEXT NOT NULL CHECK (operator_id IN ('is','contains','greater_than',
                        'less_than','equal_to','in_last','before','after','is_missing')),
          negated     INTEGER NOT NULL DEFAULT 0 CHECK (negated IN (0, 1)),
          value       TEXT,
          position    INTEGER NOT NULL
        );",
    },
    Migration {
        version: 21,
        name: "021_system_notifications",
        // Finished background work raises an OS notification alongside the
        // in-app status line. Unlike the add-a-boolean precedent of
        // migrations 009/013/017/019 the default is 1: the covered moments
        // (scan finished, pass finished, playback failed) are exactly the
        // ones the listener waits out with the window hidden, so the feature
        // ships on and the Settings card is how it is turned off.
        sql: "ALTER TABLE app_settings
          ADD COLUMN system_notifications INTEGER NOT NULL DEFAULT 1 CHECK (system_notifications IN (0, 1));",
    },
    Migration {
        version: 22,
        name: "022_window_geometry",
        // The window's persisted frame (the nsh frontend's launch geometry):
        // the normal-mode position and size in screen points, all NULL until
        // a frontend has saved a placement, and the maximized flag — a
        // maximized window carries the bounds it returns to. Full screen is
        // not persisted. Same add-a-column precedent as migration 014; NULL
        // columns with no default keep existing stores on their frontend's
        // launch default until the frontend saves.
        sql: "ALTER TABLE app_settings
          ADD COLUMN window_x REAL;
        ALTER TABLE app_settings
          ADD COLUMN window_y REAL;
        ALTER TABLE app_settings
          ADD COLUMN window_width REAL;
        ALTER TABLE app_settings
          ADD COLUMN window_height REAL;
        ALTER TABLE app_settings
          ADD COLUMN window_maximized INTEGER NOT NULL DEFAULT 0 CHECK (window_maximized IN (0, 1));",
    },
    Migration {
        version: 23,
        name: "023_appearance_mode",
        // The appearance choice becomes one persisted mode instead of a
        // lone High Contrast boolean that forgot its family: 0 = Dark
        // (the default), 1 = Light, 2 = System, 3 = Dark High Contrast,
        // 4 = Light High Contrast. SQLite refuses to DROP a column used by
        // a CHECK constraint, so the settings row is rebuilt without
        // `high_contrast` — the same precedent as migrations 010 and 012.
        //
        // A store that predated the column keeps its accessibility state:
        // high_contrast = 1 carried no family, and the old launch always
        // resolved it over Dark, so it maps to Dark High Contrast (3).
        // Every other scalar, including `metadata_version` (which is read
        // outside the Settings ports), carries over untouched.
        sql: "CREATE TABLE app_settings_new (
          id INTEGER PRIMARY KEY CHECK (id = 1),
          volume REAL,
          advanced_mode INTEGER NOT NULL DEFAULT 0 CHECK (advanced_mode IN (0, 1)),
          appearance INTEGER NOT NULL DEFAULT 0 CHECK (appearance IN (0, 1, 2, 3, 4)),
          replaygain_enabled INTEGER NOT NULL DEFAULT 0 CHECK (replaygain_enabled IN (0, 1)),
          shuffle INTEGER NOT NULL DEFAULT 0 CHECK (shuffle IN (0, 1)),
          repeat_mode INTEGER NOT NULL DEFAULT 0 CHECK (repeat_mode IN (0, 1, 2)),
          skip_hidden_files INTEGER NOT NULL DEFAULT 1 CHECK (skip_hidden_files IN (0, 1)),
          scan_formats TEXT NOT NULL DEFAULT 'mp3,m4a,aac,opus,ogg,flac,wav',
          read_embedded_artwork INTEGER NOT NULL DEFAULT 1 CHECK (read_embedded_artwork IN (0, 1)),
          smart_lists_collapsed INTEGER NOT NULL DEFAULT 0 CHECK (smart_lists_collapsed IN (0, 1)),
          close_quits_app INTEGER NOT NULL DEFAULT 0 CHECK (close_quits_app IN (0, 1)),
          metadata_version INTEGER NOT NULL DEFAULT 0,
          replaygain_mode INTEGER NOT NULL DEFAULT 0 CHECK (replaygain_mode IN (0, 1)),
          replaygain_pass_track INTEGER NOT NULL DEFAULT 0 CHECK (replaygain_pass_track IN (0, 1)),
          replaygain_pass_album INTEGER NOT NULL DEFAULT 0 CHECK (replaygain_pass_album IN (0, 1)),
          reduce_motion INTEGER NOT NULL DEFAULT 0 CHECK (reduce_motion IN (0, 1)),
          system_notifications INTEGER NOT NULL DEFAULT 1 CHECK (system_notifications IN (0, 1)),
          window_x REAL,
          window_y REAL,
          window_width REAL,
          window_height REAL,
          window_maximized INTEGER NOT NULL DEFAULT 0 CHECK (window_maximized IN (0, 1))
        );
        INSERT INTO app_settings_new (
          id, volume, advanced_mode, appearance, replaygain_enabled, shuffle,
          repeat_mode, skip_hidden_files, scan_formats, read_embedded_artwork,
          smart_lists_collapsed, close_quits_app, metadata_version,
          replaygain_mode, replaygain_pass_track, replaygain_pass_album,
          reduce_motion, system_notifications, window_x, window_y,
          window_width, window_height, window_maximized
        )
        SELECT
          id, volume, advanced_mode,
          CASE WHEN high_contrast = 1 THEN 3 ELSE 0 END,
          replaygain_enabled, shuffle, repeat_mode, skip_hidden_files,
          scan_formats, read_embedded_artwork, smart_lists_collapsed,
          close_quits_app, metadata_version, replaygain_mode,
          replaygain_pass_track, replaygain_pass_album, reduce_motion,
          system_notifications, window_x, window_y, window_width,
          window_height, window_maximized
        FROM app_settings;
        DROP TABLE app_settings;
        ALTER TABLE app_settings_new RENAME TO app_settings;",
    },
];

/// Location of the Application Store database file: `riff.sqlite3` in the
/// data-local directory, mirroring where the legacy JSON files lived.
///
/// # Errors
/// Returns an error when the platform provides no data-local directory;
/// callers treat this as a fatal startup condition.
pub fn default_store_path() -> Result<std::path::PathBuf, StoreError> {
    directories::ProjectDirs::from("", "", "riff")
        .map(|dirs| dirs.data_local_dir().join("riff.sqlite3"))
        .ok_or_else(|| {
            StoreError::InvalidOperation(
                "no data-local directory is available on this platform".to_string(),
            )
        })
}

/// A Unix-nanosecond timestamp used to suffix corrupted store files that are
/// renamed aside, so recovery tools can tell recovery attempts apart.
fn unix_nanoseconds() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default()
}

/// Rename `path` (if it exists) beside itself with a Unix-nanosecond suffix.
/// Missing files are not an error; failures surface as [`StoreError`].
fn rename_aside(path: &std::path::Path) -> Result<(), StoreError> {
    if !path.exists() {
        return Ok(());
    }
    let mut suffixed = path.as_os_str().to_owned();
    suffixed.push(format!(".{}", unix_nanoseconds()));
    std::fs::rename(path, &suffixed).map_err(|e| {
        StoreError::InvalidOperation(format!(
            "failed to set aside corrupted store file {}: {e}",
            path.display()
        ))
    })
}

/// Why an open attempt failed, decided where the recovery decision is made.
///
/// The distinction is the whole point: an integrity signal and an unreadable
/// file call for opposite answers, and one generic error cannot carry both.
enum OpenFailure {
    /// The file opened and answered, but its recorded migration state is not
    /// the one this build derives from the embedded SQL. The database is
    /// perfectly readable — only this binary's expectations reject it — so it
    /// is answered by refusing to open. Rename-aside here would throw away a
    /// store that is intact, in silence, on the strength of a disagreement
    /// about bookkeeping.
    Integrity(StoreError),
    /// The bytes at the store path no longer form a database riff can read.
    /// Answered by the rename-aside-and-rebuild recovery path.
    Corruption(StoreError),
}

impl OpenFailure {
    /// The store error this failure surfaces as. Both are fatal to a user, and
    /// the recovery decision has already been made by then.
    fn into_store_error(self) -> StoreError {
        match self {
            Self::Integrity(err) | Self::Corruption(err) => err,
        }
    }
}

/// The shared `SQLite` connection backing the `Application Store`.
///
/// A cheaply clonable handle: every clone shares the one mutex-guarded
/// connection and both session generations, so any clone can serve any of
/// the store ports.
#[derive(Clone)]
pub struct SqliteStore {
    conn: std::sync::Arc<std::sync::Mutex<Connection>>,
    library_generation: StoreGeneration,
    playlist_generation: StoreGeneration,
    /// Sender for `BackendEvents`-side change notifications. Writes are
    /// best-effort (`send()` — dropped receivers are fine) and happen
    /// exactly beside the corresponding generation bump.
    changes: Sender<StoreChanged>,
}

impl SqliteStore {
    /// Open (creating it when missing) the store at `path`, configure the
    /// connection for durability, and apply every pending migration.
    ///
    /// `changes_tx` is the sender over which this store emits
    /// [`StoreChanged`] notifications beside each generation bump
    /// (emit-beside-bump, issue 04). Clones share the sender; a dropped
    /// receiver simply suppresses future notifications.
    ///
    /// # Errors
    /// An actually-corrupt store is recovered by renaming it aside and
    /// opening a fresh one; only a failure of that recovery is returned. An
    /// **integrity signal** — a store whose recorded migration state is not
    /// the one this build derives from the embedded SQL — is returned as a
    /// fatal error with the file left exactly as it was: no rename-aside, no
    /// fresh store, nothing thrown away over a bookkeeping disagreement.
    pub fn open_and_migrate(
        path: &std::path::Path,
        changes_tx: Sender<StoreChanged>,
    ) -> Result<Self, StoreError> {
        match Self::try_open_and_migrate(path, changes_tx.clone()) {
            Ok(store) => Ok(store),
            // The file is readable; only this build's expectations reject it.
            Err(failure @ OpenFailure::Integrity(_)) => {
                tracing::error!(
                    "Application Store at {} was not opened; the file was left untouched",
                    path.display()
                );
                Err(failure.into_store_error())
            }
            Err(OpenFailure::Corruption(failure)) => {
                Self::recover_from_failure(path, failure, changes_tx)
            }
        }
    }

    /// Open the store for writing, configure it, and migrate it. Called after
    /// the read-only integrity probe passed (or the file was absent).
    fn open_writable_and_migrate(
        path: &std::path::Path,
        changes_tx: Sender<StoreChanged>,
    ) -> Result<Self, OpenFailure> {
        // SQLite creates a missing database file but never its parent
        // directory, and on a first launch — or after the data directory has
        // been removed by hand — nothing else brings that directory into
        // existence, so creation belongs here, beside the promise that a
        // missing Store starts fresh.
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| {
                OpenFailure::Corruption(StoreError::InvalidOperation(format!(
                    "failed to create the Application Store directory at {}: {e}",
                    parent.display()
                )))
            })?;
        }
        let conn = Connection::open(path).map_err(|e| {
            OpenFailure::Corruption(StoreError::InvalidOperation(format!(
                "failed to open Application Store at {}: {e}",
                path.display()
            )))
        })?;
        Self::configure_and_migrate(conn, changes_tx)
    }

    /// Best-effort open without recovery; the failure carries both the exact
    /// stage (open, integrity check, or migration) that failed and what that
    /// stage means: an integrity signal, or a store that no longer opens.
    fn try_open_and_migrate(
        path: &std::path::Path,
        changes_tx: Sender<StoreChanged>,
    ) -> Result<Self, OpenFailure> {
        // WAL recovery requires write access to the `-shm`/`-wal` siblings;
        // a corrupt database must not get the chance to trigger SQLite's own
        // recovery before we can set the broken files aside, so the first
        // connection opens in read-only mode.
        let read_only = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
        match Connection::open_with_flags(path, read_only) {
            Ok(probe) => {
                // The file exists and is readable: run the integrity check on
                // this probe connection so corruption is detected BEFORE any
                // connection attempts to write or recover the database.
                let check_result: Result<String, _> =
                    probe.query_row("PRAGMA quick_check", [], |row| row.get(0));
                drop(probe);
                if let Ok(result) = check_result {
                    if result == "ok" {
                        // Healthy store: proceed with the real (writable)
                        // connection and normal migrations.
                        return Self::open_writable_and_migrate(path, changes_tx);
                    }
                    return Err(OpenFailure::Corruption(StoreError::InvalidOperation(
                        format!(
                            "Application Store at {} failed integrity check: {result}",
                            path.display()
                        ),
                    )));
                }
                // quick_check itself errored (e.g. unreadable schema):
                // treat as corrupt and fail through the recovery path.
                Err(OpenFailure::Corruption(StoreError::InvalidOperation(
                    format!(
                        "Application Store at {} failed integrity check (quick_check error)",
                        path.display()
                    ),
                )))
            }
            Err(open_err) if path.exists() => Err(OpenFailure::Corruption(
                StoreError::InvalidOperation(format!(
                    "Application Store at {} failed integrity check: {open_err}",
                    path.display()
                )),
            )),
            Err(_missing_file) => {
                // A missing file is a normal fresh start; any other state is
                // handled by the arms above.
                Self::open_writable_and_migrate(path, changes_tx)
            }
        }
    }

    /// Automatic corruption recovery: when the store cannot be opened, read,
    /// or migrated, the database file and its `-wal`/`-shm` siblings are
    /// renamed aside (Unix-nanosecond suffixed, preserved for recovery tools)
    /// and a fresh store is created. Only a failure of the recovery itself is
    /// a fatal startup error.
    ///
    /// Reached only for [`OpenFailure::Corruption`]: an integrity signal is
    /// answered by refusing to open, so nothing here ever sees one.
    fn recover_from_failure(
        path: &std::path::Path,
        failure: StoreError,
        changes_tx: Sender<StoreChanged>,
    ) -> Result<Self, StoreError> {
        tracing::warn!(
            "Application Store failed at {}: attempting automatic recovery ({failure})",
            path.display()
        );
        for suffix in ["-wal", "-shm", ""] {
            let mut sibling = path.as_os_str().to_owned();
            sibling.push(suffix);
            let existed = match std::fs::symlink_metadata(&sibling) {
                Ok(meta) => meta.is_file(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                Err(e) => {
                    return Err(StoreError::InvalidOperation(format!(
                        "fatal: failed to inspect corrupted store file {}: {e}",
                        sibling.to_string_lossy()
                    )));
                }
            };
            if existed {
                rename_aside(std::path::Path::new(&sibling))?;
            }
        }
        match Self::try_open_and_migrate(path, changes_tx) {
            Ok(store) => Ok(store),
            Err(recovery_failure) => Err(StoreError::InvalidOperation(format!(
                "fatal: Application Store at {} could not be recovered after {}: {}",
                path.display(),
                failure,
                recovery_failure.into_store_error()
            ))),
        }
    }

    /// Apply every pending migration to the already-open store. Idempotent:
    /// applied versions are verified against the digest derived from their own
    /// SQL and skipped, pending ones are applied exactly once.
    pub fn apply_migrations(&mut self) -> Result<(), StoreError> {
        let conn = self.conn.lock_or_recover();
        Self::run_migrations(&conn).map_err(OpenFailure::into_store_error)
    }

    /// Run `f` with the underlying connection, locking it for the duration
    /// of the call (recovering from a poisoned lock rather than panicking).
    /// Used by infrastructure tests at the port boundary; later store
    /// features build on this access path.
    pub fn with_connection<T>(
        &self,
        f: impl FnOnce(&Connection) -> rusqlite::Result<T>,
    ) -> Result<T, StoreError> {
        let conn = self.conn.lock_or_recover();
        f(&conn).map_err(|e| op_error("store query failed", e))
    }

    /// Record whether a playlist mutation committed by bumping the session
    /// playlist generation exactly on commit (ADR 0002). The bump itself is
    /// the mutation's whole observable — the session projections read the
    /// counter, and nothing downstream consumes a notice about it, so no
    /// change event is pushed here.
    fn bump_playlist_generation_on_commit(&self, committed: bool) {
        if committed {
            self.playlist_generation.bump();
        }
    }

    /// Record whether a Library mutation committed by bumping the session
    /// Library generation exactly on commit (ADR 0002), then push a
    /// [`StoreChanged::Library`] beside the bump. The emit happens inside
    /// this method so callers cannot forget it; best-effort (`send()`),
    /// dropped receivers are fine.
    fn bump_library_generation_on_commit(&self, committed: bool) {
        if committed {
            let generation = self.library_generation.bump();
            let _ = self.changes.send(StoreChanged::Library(generation));
        }
    }

    fn configure_and_migrate(
        mut conn: Connection,
        changes: Sender<StoreChanged>,
    ) -> Result<Self, OpenFailure> {
        Self::configure_connection(&mut conn).map_err(OpenFailure::Corruption)?;
        Self::run_migrations(&conn)?;
        Ok(Self {
            conn: std::sync::Arc::new(std::sync::Mutex::new(conn)),
            library_generation: StoreGeneration::new(),
            playlist_generation: StoreGeneration::new(),
            changes,
        })
    }

    /// Durability setup required by the spec: WAL journal mode,
    /// synchronous=NORMAL, foreign keys ON, and a short busy timeout.
    fn configure_connection(conn: &mut Connection) -> Result<(), StoreError> {
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|e| op_error("failed to enable WAL mode", e))?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(|e| op_error("failed to set synchronous=NORMAL", e))?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(|e| op_error("failed to enable foreign keys", e))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|e| op_error("failed to set busy timeout", e))?;
        // Folder prefix queries match paths byte-for-byte like the former
        // in-memory `Path::starts_with` checks; SQLite's default ASCII case
        // folding for LIKE would silently widen every folder query.
        conn.pragma_update(None, "case_sensitive_like", "ON")
            .map_err(|e| op_error("failed to enable case-sensitive LIKE", e))?;
        Ok(())
    }

    /// Bring the schema up to date by applying every pending migration in
    /// order. Each migration commits atomically with its bookkeeping row;
    /// any failure rolls back that migration completely (nothing partially
    /// applies) and aborts startup.
    ///
    /// A recorded checksum that is not the digest of its own migration's SQL
    /// is an [`OpenFailure::Integrity`] signal, not corruption: the database
    /// is intact and the disagreement is about bookkeeping, so the caller
    /// refuses to open rather than rebuilding.
    fn run_migrations(conn: &Connection) -> Result<(), OpenFailure> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY,
                checksum TEXT NOT NULL,
                name TEXT NOT NULL UNIQUE,
                applied_at INTEGER NOT NULL
             );",
        )
        .map_err(|e| {
            OpenFailure::Corruption(StoreError::InvalidOperation(format!(
                "failed to prepare schema_migrations table: {e}"
            )))
        })?;

        for migration in MIGRATIONS {
            // Derived from this migration's own SQL, so there is no list to
            // fall out of step with the statements it claims to describe.
            let expected_checksum = migration.checksum();
            let already_applied: Option<String> = conn
                .query_row(
                    "SELECT checksum FROM schema_migrations WHERE version = ?1",
                    [migration.version],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| {
                    OpenFailure::Corruption(StoreError::InvalidOperation(format!(
                        "failed to read migration state for version {}: {e}",
                        migration.version
                    )))
                })?;
            if let Some(recorded) = already_applied {
                if recorded != expected_checksum {
                    return Err(OpenFailure::Integrity(StoreError::InvalidOperation(
                        format!(
                            "fatal: the Application Store refused to open because migration {} ({}) \
                             has been tampered with: the checksum it recorded ({recorded}) is not \
                             the digest this build derives from that migration's own SQL \
                             ({expected_checksum}). The file was left exactly as it was; delete it \
                             (or move it aside) and relaunch to start from a fresh Application Store",
                            migration.version, migration.name
                        ),
                    )));
                }
                continue;
            }

            conn.execute_batch(
                "BEGIN;
                 CREATE TABLE IF NOT EXISTS schema_migrations (
                    version INTEGER PRIMARY KEY,
                    checksum TEXT NOT NULL,
                    name TEXT NOT NULL UNIQUE,
                    applied_at INTEGER NOT NULL
                 );",
            )
            .and_then(|()| {
                conn.execute(
                    "INSERT INTO schema_migrations(version, checksum, name, applied_at)
                     VALUES (?1, ?2, ?3, 0)",
                    rusqlite::params![migration.version, expected_checksum, migration.name],
                )
                .map(|_| ())
            })
            .and_then(|()| conn.execute_batch(migration.sql))
            .and_then(|()| conn.execute_batch("COMMIT;"))
            .map_err(|e| {
                let _ = conn.execute_batch("ROLLBACK;");
                OpenFailure::Corruption(StoreError::InvalidOperation(format!(
                    "failed to apply migration {} ({}): {e}",
                    migration.version, migration.name
                )))
            })?;
        }
        Ok(())
    }
}

impl StoreMigrations for SqliteStore {
    fn open_and_migrate(&self, path: &std::path::Path) -> Result<(), StoreError> {
        Self::open_and_migrate(path, self.changes.clone()).map(|_| ())
    }
}

/// Rebuild a `SystemTime` from the store's UTC epoch-nanosecond encoding
/// (the inverse of [`nanos_from_system_time`]).
fn system_time_from_nanos(nanos: i64) -> SystemTime {
    let offset = std::time::Duration::from_nanos(nanos.unsigned_abs());
    if nanos >= 0 {
        UNIX_EPOCH + offset
    } else {
        UNIX_EPOCH - offset
    }
}

/// UTC epoch-nanosecond encoding for a `SystemTime` — the clock every history
/// fact in the store is stamped with, and the same one a Rule's `in_last`
/// window counts back from.
pub(crate) fn nanos_from_system_time(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_nanos()).unwrap_or(i64::MAX),
        Err(e) => -i64::try_from(e.duration().as_nanos()).unwrap_or(i64::MAX),
    }
}

/// The clock a Custom Smart Playlist row is stamped with: the same
/// Unix-nanosecond reading the play-history facts use, so `created_at` is
/// comparable with them.
pub(crate) fn now_nanos() -> i64 {
    nanos_from_system_time(SystemTime::now())
}

impl PlaylistStore for SqliteStore {
    /// The session playlist generation this handle bumps after each
    /// committed playlist mutation (ADR 0002). Clones share it — the port
    /// read answers the store's own counter.
    fn playlist_generation(&self) -> StoreGeneration {
        self.playlist_generation.clone()
    }

    /// Load every Playlist in creation order with its entries in playlist
    /// order. Dangling Track references load unchanged — validity is decided
    /// at read time by the app layer, never by the schema.
    fn load_playlists(&self) -> Result<Vec<Playlist>, StoreError> {
        self.with_connection(|conn| {
            let mut stmt =
                conn.prepare_cached("SELECT id, name, created_at FROM playlists ORDER BY rowid")?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?;
            // Prepared once for the whole loop (allocation plan 4.1): the
            // per-playlist entries query no longer re-prepares per row.
            let mut entries = conn.prepare_cached(
                "SELECT track_id FROM playlist_entries
                 WHERE playlist_id = ?1 ORDER BY position",
            )?;
            let mut playlists = Vec::new();
            for row in rows {
                let (id, name, created_at) = row?;
                let tracks = entries
                    .query_map([&id], |r| r.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?;
                playlists.push(Playlist {
                    id: PlaylistId(id),
                    name,
                    tracks: tracks.into_iter().map(TrackId).collect(),
                    created: Some(system_time_from_nanos(created_at)),
                });
            }
            Ok(playlists)
        })
        .map_err(|e| op_error("failed to load playlists", e))
    }

    /// One Playlist's entries in playlist order, each with its Library
    /// validity from a LEFT JOIN against tracks: `valid` is true exactly
    /// when the referenced track row exists. Dangling references stay
    /// listed with their track unset (ADR 0001); unknown playlist ids yield
    /// an empty `Vec`.
    fn load_playlist_entries(&self, id: &PlaylistId) -> Result<Vec<PlaylistEntry>, StoreError> {
        self.with_connection(|conn| {
            // The two tables share no column names, so the unqualified
            // [`TRACK_COLUMNS`] resolve to `tracks`; the trailing
            // `e.track_id` (index [`TRACK_COLUMN_COUNT`]) is the entry's own
            // reference, which survives the join even when dangling. A
            // dangling row has NULL in every tracks column, so `path`
            // (index 0) being NULL is the validity bit.
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {TRACK_COLUMNS}, e.track_id
                 FROM playlist_entries e
                 LEFT JOIN tracks ON tracks.path = e.track_id
                 WHERE e.playlist_id = ?1
                 ORDER BY e.position"
            ))?;
            let rows = stmt.query_map([&id.0], |row| {
                let entry_id: String = row.get(TRACK_COLUMN_COUNT)?;
                let track = if row.get::<_, Option<String>>(0)?.is_some() {
                    Some(track_from_row(row)?)
                } else {
                    None
                };
                Ok(PlaylistEntry {
                    valid: track.is_some(),
                    id: TrackId(entry_id),
                    track,
                })
            })?;
            rows.collect()
        })
        .map_err(|e| op_error("failed to load playlist entries", e))
    }

    /// One immediate durable transaction: the playlist row plus its initial
    /// entries commit together or not at all. The sidebar-wide name rule runs
    /// first, inside the same transaction, so a refused name writes nothing.
    fn create_playlist(
        &mut self,
        name: &str,
        initial_tracks: &[TrackId],
    ) -> Result<PlaylistId, StoreError> {
        self.mutate(
            SessionGeneration::Playlists,
            Result::is_ok,
            "failed to create playlist",
            |conn| Self::create_playlist_in_tx(conn, name, initial_tracks),
        )
    }

    /// One immediate durable transaction: only the renamed row is written.
    /// The new name goes through the sidebar-wide name rule first, with this
    /// row's own id exempt, so a rename that changes nothing never refuses the
    /// row it started from.
    fn rename_playlist(&mut self, id: &PlaylistId, new_name: &str) -> Result<bool, StoreError> {
        self.mutate(
            SessionGeneration::Playlists,
            |renamed| matches!(renamed, Ok(true)),
            "failed to rename playlist",
            |conn| {
                Self::reject_taken_sidebar_name(conn, new_name, Some(&id.0))?;
                conn.execute(
                    "UPDATE playlists SET name = ?2 WHERE id = ?1",
                    rusqlite::params![id.0, new_name.trim()],
                )
                .map(|rows| rows > 0)
            },
        )
    }

    /// One immediate durable transaction: the playlist row goes and its
    /// entries cascade; no other playlist's data is rewritten.
    fn delete_playlist(&mut self, id: &PlaylistId) -> Result<bool, StoreError> {
        self.mutate(
            SessionGeneration::Playlists,
            |deleted| matches!(deleted, Ok(true)),
            "failed to delete playlist",
            |conn| {
                conn.execute("DELETE FROM playlists WHERE id = ?1", [&id.0])
                    .map(|rows| rows > 0)
            },
        )
    }

    /// One immediate durable transaction: a single appended entry row, or
    /// nothing when the playlist is unknown or the entry already exists.
    fn add_playlist_entry(&mut self, id: &PlaylistId, track: &TrackId) -> Result<bool, StoreError> {
        self.mutate(
            SessionGeneration::Playlists,
            |added| matches!(added, Ok(true)),
            "failed to add playlist entry",
            |conn| {
                let known: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM playlists WHERE id = ?1",
                    [&id.0],
                    |row| row.get(0),
                )?;
                if known == 0 {
                    return Ok(false);
                }
                let duplicate: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM playlist_entries
                     WHERE playlist_id = ?1 AND track_id = ?2",
                    rusqlite::params![id.0, track.0],
                    |row| row.get(0),
                )?;
                if duplicate > 0 {
                    return Ok(false);
                }
                let next: i64 = conn.query_row(
                    "SELECT COALESCE(MAX(position), -1) + 1 FROM playlist_entries
                     WHERE playlist_id = ?1",
                    [&id.0],
                    |row| row.get(0),
                )?;
                conn.execute(
                    "INSERT INTO playlist_entries(playlist_id, position, track_id)
                     VALUES (?1, ?2, ?3)",
                    rusqlite::params![id.0, next, track.0],
                )?;
                Ok(true)
            },
        )
    }

    /// One immediate durable transaction removing every occurrence of the
    /// Track reference from the playlist's entries.
    fn remove_playlist_entries(
        &mut self,
        id: &PlaylistId,
        track: &TrackId,
    ) -> Result<bool, StoreError> {
        self.mutate(
            SessionGeneration::Playlists,
            |removed| matches!(removed, Ok(true)),
            "failed to remove playlist entries",
            |conn| {
                conn.execute(
                    "DELETE FROM playlist_entries WHERE playlist_id = ?1 AND track_id = ?2",
                    rusqlite::params![id.0, track.0],
                )
                .map(|rows| rows > 0)
            },
        )
    }

    /// One immediate durable transaction rewriting the playlist's entries to
    /// exactly `ordered` (positions 0..n): the delete and every reinsert
    /// commit together or not at all, so a crash mid-reorder can never leave
    /// a truncated or duplicated entry list.
    fn reorder_playlist_entries(
        &mut self,
        id: &PlaylistId,
        ordered: &[TrackId],
    ) -> Result<bool, StoreError> {
        self.mutate(
            SessionGeneration::Playlists,
            |reordered| matches!(reordered, Ok(true)),
            "failed to reorder playlist entries",
            |conn| {
                let known: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM playlists WHERE id = ?1",
                    [&id.0],
                    |row| row.get(0),
                )?;
                if known == 0 {
                    return Ok(false);
                }
                conn.execute(
                    "DELETE FROM playlist_entries WHERE playlist_id = ?1",
                    [&id.0],
                )?;
                for (position, track) in ordered.iter().enumerate() {
                    conn.execute(
                        "INSERT INTO playlist_entries(playlist_id, position, track_id)
                         VALUES (?1, ?2, ?3)",
                        rusqlite::params![
                            id.0,
                            i64::try_from(position).unwrap_or(i64::MAX),
                            track.0
                        ],
                    )?;
                }
                Ok(true)
            },
        )
    }
}

impl LibraryMutationStore for SqliteStore {
    /// One immediate durable transaction per batch: parents are created
    /// first (album identity `(album artist, title)`, year/genre from the
    /// first-added track), then every track upserts by path with its play
    /// history columns excluded from the update branch, so rescans refresh
    /// metadata without ever touching history.
    fn apply_scan_batch(&mut self, tracks: &[Track]) -> Result<usize, StoreError> {
        self.mutate(
            SessionGeneration::Library,
            Result::is_ok,
            "failed to apply scan batch",
            |conn| Self::apply_scan_batch_in_tx(conn, tracks),
        )
    }

    /// One immediate durable transaction per finished play: a single-row
    /// update bumps `play_count` and stamps `last_played` together, so a
    /// crash right afterward cannot lose the play.
    fn record_track_played(
        &mut self,
        id: &TrackId,
        played_at: SystemTime,
    ) -> Result<bool, StoreError> {
        self.mutate(
            SessionGeneration::Library,
            |recorded| matches!(recorded, Ok(true)),
            "failed to record played track",
            |conn| {
                conn.execute(
                    "UPDATE tracks SET play_count = play_count + 1, last_played_nanos = ?1
                     WHERE path = ?2",
                    rusqlite::params![nanos_from_system_time(played_at), id.0],
                )
                .map(|rows| rows > 0)
            },
        )
    }

    /// One immediate durable transaction per favorite toggle: the
    /// single-row update commits alone, so a crash right after a toggle
    /// cannot lose it. The `favorite != ?1` guard makes a redundant set a
    /// no-op — nothing is written and no projection is invalidated.
    fn set_track_favorite(&mut self, id: &TrackId, favorite: bool) -> Result<bool, StoreError> {
        self.mutate(
            SessionGeneration::Library,
            |set| matches!(set, Ok(true)),
            "failed to set the favorite flag",
            |conn| {
                conn.execute(
                    "UPDATE tracks SET favorite = ?1
                     WHERE path = ?2 AND favorite != ?1",
                    rusqlite::params![favorite, id.0],
                )
                .map(|rows| rows > 0)
            },
        )
    }

    /// One immediate durable transaction for a tag edit: the metadata upsert
    /// (history columns excluded) plus the album year/genre re-derivation and
    /// orphan cleanup commit together or not at all.
    fn apply_tag_refresh(&mut self, track: &Track) -> Result<(), StoreError> {
        self.mutate(
            SessionGeneration::Library,
            Result::is_ok,
            "failed to apply tag refresh",
            |conn| Self::apply_tag_refresh_in_tx(conn, track),
        )
    }

    /// One immediate durable transaction removing exactly the root's tracks,
    /// their orphaned parents, and the root's own library-path record.
    /// Playlist entries are deliberately untouched — dangling references are
    /// valid product behavior.
    ///
    /// Which stored paths belong to the root is the module's one folder-prefix
    /// rule, [`FOLDER_PREFIX_SQL`] bound through [`folder_prefix_params`] —
    /// the same membership the folder reads (`folder_has_audio`,
    /// `folder_track_count`, `tracks_in_folder`, ...) answer. Folding the
    /// delete onto it is what keeps the two in agreement: a trailing-separator
    /// (`m:\one\`), bare (`m:\`), or metacharacter-bearing (`%`, `_`, `#`) root
    /// spelling removes the subtree the reads report, while a root that is a
    /// sibling's byte-prefix (`m:\music` vs `m:\music2\...`) never does.
    fn remove_library_path(&mut self, root: &std::path::Path) -> Result<usize, StoreError> {
        let root_text = root.to_string_lossy().into_owned();
        let params = folder_prefix_params(&root_text);
        self.mutate(
            SessionGeneration::Library,
            Result::is_ok,
            "failed to remove library path",
            |conn| {
                conn.execute(
                    &format!("DELETE FROM tracks WHERE {FOLDER_PREFIX_SQL}"),
                    rusqlite::params![params[0], params[1], params[2]],
                )
                .and_then(|count| {
                    Self::delete_orphaned_parents(conn)?;
                    conn.execute("DELETE FROM library_paths WHERE path = ?1", [&root_text])?;
                    Ok(count)
                })
            },
        )
    }

    /// One immediate durable transaction: all tracks (history included),
    /// then every album and artist left without tracks via the shared
    /// orphan cleanup. Playlists and Settings tables are never touched. Any
    /// failure rolls the whole wipe back — nothing partially clears.
    fn clear_library(&mut self) -> Result<usize, StoreError> {
        self.mutate(
            SessionGeneration::Library,
            Result::is_ok,
            "failed to clear the library",
            |conn| {
                conn.execute("DELETE FROM tracks", []).and_then(|count| {
                    Self::delete_orphaned_parents(conn)?;
                    Ok(count)
                })
            },
        )
    }

    /// Overwrite the last-scan summary in `store_metadata` as ONE immediate
    /// durable transaction, then bump + notify the session Library
    /// generation beside the commit. The value packs
    /// `{finished nanos}:{files}:{errors}` in one string so the summary is
    /// as atomic as the timestamp ever was (design-handoff issue 12).
    fn record_full_scan_completed(&mut self, summary: FullScanSummary) -> Result<(), StoreError> {
        let nanos = nanos_from_system_time(summary.at);
        let value = format!("{}:{}:{}", nanos, summary.files, summary.errors);
        self.mutate(
            SessionGeneration::Library,
            Result::is_ok,
            "failed to record the last scan",
            |conn| {
                conn.execute(
                    "INSERT INTO store_metadata (key, value) VALUES ('last_full_scan', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    [value],
                )
                .map(|_| ())
            },
        )
    }

    /// One durable write of the metadata version. Deliberately NOT a
    /// generation bump: the column describes how the collection was read, not
    /// any of its facts, so no Session Projection has to refetch for it.
    fn stamp_metadata_version(&mut self, version: u32) -> Result<(), StoreError> {
        self.mutate(
            SessionGeneration::None,
            |_| false,
            "failed to stamp the metadata version",
            |conn| {
                conn.execute(
                    "UPDATE app_settings SET metadata_version = ?1 WHERE id = 1",
                    [i64::from(version)],
                )
                .map(|_| ())
            },
        )
    }

    // The four Custom Smart Playlist writes. Each is one durable transaction of
    // the same shape as every mutation above, and each moves the **playlist**
    // generation — a list's name and Rule tree are list identity — while which
    // Tracks match moves with the Library generation, because that is a query
    // over Tracks. The odd pairing is intentional and is stated on the port.
    //
    // Bodies live in [`super::smart_playlist_tree`], one module holding the whole
    // rule-tree storage question, so this file stays the place where the
    // transaction and generation discipline is written once.

    fn save_smart_playlist(
        &mut self,
        id: Option<&PlaylistId>,
        name: &str,
        tree: &SmartPlaylistTree,
    ) -> Result<PlaylistId, StoreError> {
        self.save_smart_playlist_write(id, name, tree)
    }

    fn rename_smart_playlist(
        &mut self,
        id: &PlaylistId,
        new_name: &str,
    ) -> Result<bool, StoreError> {
        self.rename_smart_playlist_write(id, new_name)
    }

    fn delete_smart_playlist(&mut self, id: &PlaylistId) -> Result<bool, StoreError> {
        self.delete_smart_playlist_write(id)
    }

    fn duplicate_smart_playlist(
        &mut self,
        id: &PlaylistId,
    ) -> Result<Option<PlaylistId>, StoreError> {
        self.duplicate_smart_playlist_write(id)
    }
}

/// UTC epoch-nanosecond integer encoding for a `Duration` (the store's
/// on-disk format for track durations), saturating at `i64::MAX`.
fn duration_to_nanos(duration: Duration) -> i64 {
    i64::try_from(duration.as_nanos()).unwrap_or(i64::MAX)
}

/// The independent genre entries of a stored genre string: split on `;`,
/// trim surrounding whitespace, and drop empty segments. A tag like
/// `"Rock; Jazz"` contributes the two entries `Rock` and `Jazz`.
fn genre_segments(genre: &str) -> impl Iterator<Item = &str> {
    genre.split(';').map(str::trim).filter(|g| !g.is_empty())
}

/// Whether a stored (possibly multi-value) genre string carries `target`
/// as one of its independent entries. Segment boundaries make this exact:
/// `"Indie Rock"` never matches `"Rock"` even though it contains the
/// substring.
fn genre_contains(stored: &str, target: &str) -> bool {
    genre_segments(stored).any(|g| g == target)
}

/// Run `f` as one immediate durable transaction: `BEGIN IMMEDIATE`, then
/// `f`, then `COMMIT` on success — or `ROLLBACK` and the propagated error
/// on failure. Every mutating store method wraps its writes in this, so the
/// begin/commit/rollback discipline is written exactly once.
fn in_tx<T>(
    conn: &Connection,
    f: impl FnOnce(&Connection) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    conn.execute_batch("BEGIN IMMEDIATE;")?;
    match f(conn) {
        Ok(value) => conn.execute_batch("COMMIT;").map(|()| value),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(e)
        }
    }
}

/// Wrap a failure as a [`StoreError::InvalidOperation`] carrying the failing
/// operation's context — the one spelling of that conversion for every store
/// method, over either a rusqlite error or an already-wrapped store error.
fn op_error(context: &str, e: impl std::fmt::Display) -> StoreError {
    StoreError::InvalidOperation(format!("{context}: {e}"))
}

/// Which session generation a committed store mutation moves, and which
/// [`StoreChanged`] notice rides out beside that bump (ADR 0002).
///
/// The store's two counters are independent on purpose — a playlist entry
/// edit must never invalidate a Library projection — so the target is named
/// by each mutation instead of being derived from it.
/// [`None`](Self::None) is the durable write no Session Projection keys on.
#[derive(Clone, Copy)]
pub(crate) enum SessionGeneration {
    /// The session Library generation
    /// ([`LibraryQueryStore::library_generation`]), whose notice is
    /// [`StoreChanged::Library`].
    Library,
    /// The session playlist generation
    /// ([`PlaylistStore::playlist_generation`]) — the counter the session
    /// projections read directly; no change notice carries it.
    Playlists,
    /// Neither counter: the write commits durably and nothing refetches for
    /// it — the Settings block and the metadata version stamp.
    None,
}

impl SqliteStore {
    /// One mutating store write, end to end: take the connection lock, run
    /// `f` as ONE immediate durable transaction ([`in_tx`]), wrap any failure
    /// in the operation's own context ([`op_error`]), and — when `committed`
    /// reports that the write landed — move the session generation
    /// `generation` names and push its [`StoreChanged`] notice beside the
    /// bump.
    ///
    /// Every mutating store method folds its prologue through this one, so
    /// the lock, the transaction, the failure wrapping, and the bump-or-not
    /// rule are each written exactly once.
    ///
    /// `committed` is the write's own answer to "did this land anything?": a
    /// mutation that can no-op answers `matches!(written, Ok(true))`, and one
    /// that bumps on any successful commit answers `Result::is_ok` (clippy
    /// rejects the `matches!(written, Ok(_))` spelling as a redundant
    /// pattern). The writes that must NOT bump say so twice over —
    /// [`SessionGeneration::None`] and an always-false predicate — so the
    /// exception is stated rather than implied by a line that is not there.
    pub(crate) fn mutate<T>(
        &mut self,
        generation: SessionGeneration,
        committed: impl FnOnce(&Result<T, StoreError>) -> bool,
        context: &'static str,
        f: impl FnOnce(&Connection) -> rusqlite::Result<T>,
    ) -> Result<T, StoreError> {
        let written = self
            .with_connection(|conn| in_tx(conn, f))
            .map_err(|e| op_error(context, e));
        match generation {
            SessionGeneration::Library => {
                self.bump_library_generation_on_commit(committed(&written));
            }
            SessionGeneration::Playlists => {
                self.bump_playlist_generation_on_commit(committed(&written));
            }
            SessionGeneration::None => {}
        }
        written
    }
}

/// Widen a SQL `COUNT(*)` to `usize`, saturating at `usize::MAX` on the
/// unreachable overflow path.
fn count_usize(count: i64) -> usize {
    usize::try_from(count).unwrap_or(usize::MAX)
}

/// Count every independent genre entry across the stored genre strings a
/// query yields, sorted by genre name ascending — the shared body of
/// `genre_counts`, `hit_genre_counts`, and `genres_window_on`.
fn sorted_genre_counts(
    rows: impl Iterator<Item = rusqlite::Result<String>>,
) -> rusqlite::Result<Vec<GenreCount>> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for row in rows {
        for segment in genre_segments(&row?) {
            *counts.entry(segment.to_string()).or_insert(0) += 1;
        }
    }
    let mut entries: Vec<GenreCount> = counts
        .into_iter()
        .map(|(genre, tracks)| GenreCount { genre, tracks })
        .collect();
    entries.sort_by(|a, b| a.genre.cmp(&b.genre));
    Ok(entries)
}

/// Push one joined `(album, track-path)` row into a consecutive-group
/// window listing: when the listing's last entry is the same album, the
/// row's path joins it; otherwise the row opens the next album. An absent
/// path (a LEFT JOIN miss) contributes no track — a name-hit album with no
/// matching track still appears, with an empty track list.
fn push_album_row(
    albums: &mut Vec<Album>,
    artist: String,
    title: String,
    year: Option<i64>,
    genre: Option<String>,
    path: Option<String>,
) {
    if albums
        .last()
        .is_some_and(|a: &Album| a.artist == artist && a.title == title)
    {
        if let Some(path) = path {
            albums
                .last_mut()
                .expect("just checked")
                .tracks
                .push(TrackId(path));
        }
    } else {
        albums.push(Album {
            artist,
            title,
            year: narrow_u32(year),
            genre,
            tracks: path.map(|path| vec![TrackId(path)]).unwrap_or_default(),
        });
    }
}

/// Push one joined `(artist, album-title)` row into a consecutive-group
/// window listing; the album key spelling is `"{artist} - {title}"`. An
/// absent title (a LEFT JOIN miss) contributes no album key — a name-hit
/// artist whose albums are not themselves hits still appears.
fn push_artist_row(artists: &mut Vec<Artist>, name: String, hit_title: Option<String>) {
    if artists.last().is_some_and(|a: &Artist| a.name == name) {
        if let Some(title) = hit_title {
            artists
                .last_mut()
                .expect("just checked")
                .albums
                .push(format!("{name} - {title}"));
        }
    } else {
        let key = hit_title.map(|t| format!("{name} - {t}"));
        artists.push(Artist {
            name,
            albums: key.map(|k| vec![k]).unwrap_or_default(),
        });
    }
}

impl SqliteStore {
    /// Scan-batch body shared with the transaction wrapper above.
    fn apply_scan_batch_in_tx(conn: &Connection, tracks: &[Track]) -> rusqlite::Result<usize> {
        let mut written = 0;
        for track in tracks {
            // Resolved display fallbacks drive grouping and the FK chain;
            // raw optional metadata is stored alongside for exact
            // round-trips (search parity uses the raw values). The display
            // keys are owned copies — the scan path is cold (10-track
            // batches), and owned `String`s bind straight into the queries.
            let album_artist_key = track.metadata.display_album_artist().into_owned();
            let album_title_key = track.metadata.display_album().into_owned();
            conn.execute(
                "INSERT OR IGNORE INTO artists(name, name_lower) VALUES (?1, ?2)",
                rusqlite::params![&album_artist_key, album_artist_key.to_lowercase()],
            )?;
            // OR IGNORE keeps the first-added track's year/genre derivation.
            conn.execute(
                "INSERT OR IGNORE INTO albums(
                    album_artist, title, year, genre,
                    album_artist_lower, title_lower
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    album_artist_key,
                    album_title_key,
                    track.metadata.year.map(i64::from),
                    track.metadata.genre,
                    album_artist_key.to_lowercase(),
                    album_title_key.to_lowercase(),
                ],
            )?;

            let search_text = track.metadata.search_text();
            let duration_nanos = track.duration.map(duration_to_nanos);
            conn.execute(
                "INSERT INTO tracks(
                    path, title, artist, album, album_artist,
                    track_number, disc_number, genre, year, composer, comment,
                    replaygain_track_gain, replaygain_track_peak,
                    duration_nanos, sample_rate, channels,
                    play_count, last_played_nanos, date_added_nanos,
                    search_text, album_artist_key, album_title_key,
                    replaygain_album_gain, replaygain_album_peak
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5,
                    ?6, ?7, ?8, ?9, ?10, ?11,
                    ?12, ?13,
                    ?14, ?15, ?16,
                    0, NULL, ?17,
                    ?18, ?19, ?20,
                    ?21, ?22
                 )
                 ON CONFLICT(path) DO UPDATE SET
                    title = ?2, artist = ?3, album = ?4, album_artist = ?5,
                    track_number = ?6, disc_number = ?7, genre = ?8, year = ?9,
                    composer = ?10, comment = ?11,
                    replaygain_track_gain = ?12, replaygain_track_peak = ?13,
                    duration_nanos = ?14, sample_rate = ?15, channels = ?16,
                    search_text = ?18, album_artist_key = ?19, album_title_key = ?20,
                    replaygain_album_gain = ?21, replaygain_album_peak = ?22",
                rusqlite::params![
                    track.id.0,
                    track.metadata.title,
                    track.metadata.artist,
                    track.metadata.album,
                    track.metadata.album_artist,
                    track.metadata.track_number.map(i64::from),
                    track.metadata.disc_number.map(i64::from),
                    track.metadata.genre,
                    track.metadata.year.map(i64::from),
                    track.metadata.composer,
                    track.metadata.comment,
                    track.metadata.replaygain_track_gain.map(f64::from),
                    track.metadata.replaygain_track_peak.map(f64::from),
                    duration_nanos,
                    track.sample_rate.map(i64::from),
                    track.channels.map(i64::from),
                    track.date_added.map(nanos_from_system_time),
                    search_text,
                    album_artist_key,
                    album_title_key,
                    // `?21` and away from its `?12`/`?13` siblings on purpose:
                    // every position above is bound by number, so reordering
                    // to group the three would silently mis-file the columns
                    // it shifts — a wrong index compiles and passes clippy.
                    track.metadata.replaygain_album_gain.map(f64::from),
                    track.metadata.replaygain_album_peak.map(f64::from),
                ],
            )?;
            written += 1;
        }
        Ok(written)
    }

    /// Tag-refresh body shared with the transaction wrapper above: upsert the
    /// edited track (history columns excluded by the scan-batch upsert), then
    /// re-derive year/genre for every affected album from its first-added
    /// remaining track, and drop albums left empty plus artists left without
    /// albums so a track moving between albums cannot leave phantoms behind.
    fn apply_tag_refresh_in_tx(conn: &Connection, track: &Track) -> rusqlite::Result<()> {
        // Where the track lived before the edit, so the album it vacated is
        // re-derived (or cleaned up) too.
        let previous_keys: Option<(String, String)> = conn
            .query_row(
                "SELECT album_artist_key, album_title_key FROM tracks WHERE path = ?1",
                [&track.id.0],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        Self::apply_scan_batch_in_tx(conn, std::slice::from_ref(track))?;

        let new_key = (
            track.metadata.display_album_artist().into_owned(),
            track.metadata.display_album().into_owned(),
        );
        let mut affected: Vec<(String, String)> = Vec::with_capacity(2);
        if let Some(old) = previous_keys
            && old != new_key
        {
            affected.push(old);
        }
        affected.push(new_key);

        for (album_artist, album_title) in affected {
            // First-added remaining track drives the derivation; tracks
            // without a date sort last so insertion order (rowid) decides.
            let derived = conn
                .query_row(
                    "SELECT year, genre FROM tracks
                     WHERE album_artist_key = ?1 AND album_title_key = ?2
                     ORDER BY COALESCE(date_added_nanos, 9223372036854775807) ASC, rowid ASC
                     LIMIT 1",
                    rusqlite::params![album_artist, album_title],
                    |row| {
                        Ok((
                            row.get::<_, Option<i64>>(0)?,
                            row.get::<_, Option<String>>(1)?,
                        ))
                    },
                )
                .optional()?;
            if let Some((year, genre)) = derived {
                conn.execute(
                    "UPDATE albums SET year = ?1, genre = ?2
                     WHERE album_artist = ?3 AND title = ?4",
                    rusqlite::params![year, genre, album_artist, album_title],
                )?;
            }
        }

        Self::delete_orphaned_parents(conn)
    }

    /// Delete albums with no remaining tracks, then artists with no remaining
    /// albums. Albums are deleted first so an artist's emptiness is judged
    /// after its dead albums are gone. Must run inside an open transaction.
    fn delete_orphaned_parents(conn: &Connection) -> rusqlite::Result<()> {
        conn.execute(
            "DELETE FROM albums WHERE NOT EXISTS (
                SELECT 1 FROM tracks
                WHERE tracks.album_artist_key = albums.album_artist
                  AND tracks.album_title_key = albums.title
             )",
            [],
        )?;
        conn.execute(
            "DELETE FROM artists WHERE NOT EXISTS (
                SELECT 1 FROM albums WHERE albums.album_artist = artists.name
             )",
            [],
        )?;
        Ok(())
    }
}

/// UTC epoch-nanosecond decoding back into a `Duration`.
fn duration_from_nanos(nanos: i64) -> Duration {
    Duration::from_nanos(nanos.unsigned_abs())
}

/// Saturating widening used when reading integer columns back into narrow
/// domain types; values are written under CHECK constraints, so saturation
/// is unreachable in practice.
fn narrow_u32(value: Option<i64>) -> Option<u32> {
    value.map(|v| u32::try_from(v).unwrap_or(u32::MAX))
}

fn narrow_u16(value: Option<i64>) -> Option<u16> {
    value.map(|v| u16::try_from(v).unwrap_or(u16::MAX))
}

/// The track columns every read selects, in [`track_from_row`] order.
const TRACK_COLUMNS: &str = "path, title, artist, album, album_artist,
            track_number, disc_number, genre, year, composer, comment,
            replaygain_track_gain, replaygain_track_peak,
            duration_nanos, sample_rate, channels,
            play_count, last_played_nanos, date_added_nanos, search_text, favorite,
            replaygain_album_gain, replaygain_album_peak";

/// How many columns [`TRACK_COLUMNS`] expands to; result rows that append
/// extra columns after them (e.g. the playlist-entries LEFT JOIN) index
/// past this.
const TRACK_COLUMN_COUNT: usize = 23;

/// Escape SQL-LIKE wildcards and the escape character itself so a path
/// component matches literally under `LIKE ... ESCAPE '#'`: `%` and `_`
/// lose their wildcard meaning and a literal `#` cannot start an escape
/// sequence.
fn escape_like_pattern(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '#' => out.push_str("##"),
            '%' => out.push_str("#%"),
            '_' => out.push_str("#_"),
            _ => out.push(c),
        }
    }
    out
}

/// Component-wise folder prefix matching over stored track paths: the path
/// equals `?1` (the folder itself) or continues it with a path separator.
/// `?2`/`?3` carry the escaped folder followed by `/` resp. `\`; the ESCAPE
/// clause keeps `%`, `_`, and `#` in names literal. Combined with
/// `case_sensitive_like` this reproduces the former `Path::starts_with`
/// checks exactly — including the sibling-prefix trap (`a` never matches
/// `ab\...`).
const FOLDER_PREFIX_SQL: &str = "(path = ?1 OR path LIKE ?2 ESCAPE '#' OR path LIKE ?3 ESCAPE '#')";

/// A track carries a genre: the column is not `NULL` and not the empty
/// string. Every genre read filters on this one predicate — a missing genre
/// and an empty one both aggregate into nothing — and it reads the same
/// whether it opens a `WHERE` or joins an `AND`.
const HAS_GENRE_SQL: &str = "genre IS NOT NULL AND genre != ''";

/// An album's tracks come back in canonical album-track order: track number
/// ascending with missing numbers first (the legacy `unwrap_or(0)` slot), then
/// the path as tiebreak. It is the key list a plain `ORDER BY` takes, so a
/// read that sorts by something more (`artist_albums_in_genre`'s
/// `album_artist_key ASC, ...`) prefixes its own keys and appends this.
const ALBUM_TRACK_ORDER_SQL: &str = "COALESCE(track_number, 0) ASC, path ASC";

/// The album-hit predicate's one literal spelling, shared by
/// [`ALBUM_HIT_SQL`] and [`ARTIST_HIT_SQL`]. It is a macro because stable
/// Rust has no const string concatenation: `concat!` accepts only literals,
/// so this is the form both consts can splice without a second copy.
macro_rules! album_hit_sql_lit {
    () => {
        "(instr(a.album_artist_lower, ?1) > 0
     OR instr(a.title_lower, ?1) > 0
     OR EXISTS (
          SELECT 1 FROM tracks t
          WHERE t.album_artist_key = a.album_artist
            AND t.album_title_key = a.title
            AND instr(t.search_text, ?1) > 0
        ))"
    };
}

/// The hit-album predicate, spelled once: `hit_albums_page` pairs a count
/// with a window, `hit_artists_window_on` joins with it after an `AND`, and
/// [`ARTIST_HIT_SQL`] nests it inside its own. Copies that drift make a
/// Page's total disagree with its rows or attach the wrong albums, and the
/// tests exercise count and window apart, so drift compiles silently.
/// Parenthesised so it reads the same opening a `WHERE` or joining an `AND`.
const ALBUM_HIT_SQL: &str = album_hit_sql_lit!();

/// The hit-artist predicate, spelled once for the couplings
/// [`ALBUM_HIT_SQL`] names: its count must agree with its window, and its
/// window's CTE `WHERE` must agree with its `LEFT JOIN … ON`. It splices
/// [`ALBUM_HIT_SQL`]'s literal, so the nested album half cannot drift from
/// the album queries either. Parenthesised for the same `WHERE`/`AND` duality.
const ARTIST_HIT_SQL: &str = concat!(
    "(instr(ar.name_lower, ?1) > 0
        OR EXISTS (
             SELECT 1 FROM albums a
             WHERE a.album_artist = ar.name
               AND ",
    album_hit_sql_lit!(),
    "))"
);

/// Bind `[FOLDER_PREFIX_SQL]`'s three parameters for `folder`.
fn folder_prefix_params(folder_text: &str) -> [String; 3] {
    // Path parsing ignores trailing separators ("dir\" ≡ "dir") for
    // `starts_with`, so the query must too; a lone separator stays as-is.
    let mut trimmed = folder_text;
    while trimmed.len() > 1 {
        match trimmed.strip_suffix(['\\', '/']) {
            Some(stripped) => trimmed = stripped,
            None => break,
        }
    }
    let escaped = escape_like_pattern(trimmed);
    // A bare root ("/", "\\", "//") already ends in its separator, so the
    // continuation must not append another one: `/` + `/tmp/x` is
    // `/tmp/x`, not `//tmp/x`. `Path::starts_with` agrees — every absolute
    // path starts_with(`/`).
    if !trimmed.is_empty() && trimmed.chars().all(|c| c == '\\' || c == '/') {
        [
            trimmed.to_string(),
            format!("{escaped}%"),
            format!("{escaped}%"),
        ]
    } else {
        [
            trimmed.to_string(),
            format!("{escaped}/%"),
            format!("{escaped}\\%"),
        ]
    }
}

/// Narrow a `REAL` column value back into the domain's `f32` tag fields.
/// The store writes these as widened `f64`s; narrowing is exact for values
/// that were `f32` to begin with.
#[allow(clippy::cast_possible_truncation)]
fn narrow_f32(value: f64) -> f32 {
    value as f32
}

/// Reconstruct a domain Track from a row selecting [`TRACK_COLUMNS`].
fn track_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Track> {
    let path: String = row.get(0)?;
    Ok(Track {
        id: TrackId(path.clone()),
        file_path: PathBuf::from(path),
        metadata: TrackMetadata {
            title: row.get(1)?,
            artist: row.get(2)?,
            album: row.get(3)?,
            album_artist: row.get(4)?,
            track_number: narrow_u32(row.get(5)?),
            disc_number: narrow_u32(row.get(6)?),
            genre: row.get(7)?,
            year: narrow_u32(row.get(8)?),
            composer: row.get(9)?,
            comment: row.get(10)?,
            replaygain_track_gain: row.get::<_, Option<f64>>(11)?.map(narrow_f32),
            replaygain_track_peak: row.get::<_, Option<f64>>(12)?.map(narrow_f32),
            // Indexes 21/22, appended after `favorite` rather than grouped
            // with their siblings above, because [`TRACK_COLUMNS`] is read
            // positionally: moving them would shift every index below the gap
            // and mis-file those columns without failing to compile.
            replaygain_album_gain: row.get::<_, Option<f64>>(21)?.map(narrow_f32),
            replaygain_album_peak: row.get::<_, Option<f64>>(22)?.map(narrow_f32),
        },
        duration: row.get::<_, Option<i64>>(13)?.map(duration_from_nanos),
        sample_rate: narrow_u32(row.get(14)?),
        channels: narrow_u16(row.get(15)?),
        play_count: narrow_u32(Some(row.get::<_, i64>(16)?)).unwrap_or(0),
        last_played: row.get::<_, Option<i64>>(17)?.map(system_time_from_nanos),
        date_added: row.get::<_, Option<i64>>(18)?.map(system_time_from_nanos),
        favorite: row.get(20)?,
        search_text: row.get(19)?,
    })
}

impl LibraryQueryStore for SqliteStore {
    /// The session Library generation this handle bumps after each committed
    /// Library mutation (ADR 0002). Clones share it — the port read answers
    /// the store's own counter.
    fn library_generation(&self) -> StoreGeneration {
        self.library_generation.clone()
    }

    /// Resolve one `Track` by its `TrackId` (its full file path).
    fn get_track(&self, id: &TrackId) -> Result<Option<Track>, StoreError> {
        self.with_connection(|conn| {
            // Runs per finished play — cached (allocation plan 4.1).
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {TRACK_COLUMNS} FROM tracks WHERE path = ?1"
            ))?;
            let mut rows = stmt.query_map([&id.0], track_from_row)?;
            rows.next().transpose()
        })
        .map_err(|e| op_error("failed to resolve track", e))
    }

    /// One scalar read of the single settings row. The scan's freshness filter
    /// calls this once per scan, never once per path.
    fn metadata_version(&self) -> Result<u32, StoreError> {
        let stored = self
            .with_connection(|conn| {
                conn.query_row(
                    "SELECT metadata_version FROM app_settings WHERE id = 1",
                    [],
                    |row| row.get::<_, i64>(0),
                )
            })
            .map_err(|e| op_error("failed to read metadata version", e))?;
        Ok(u32::try_from(stored).unwrap_or(u32::MAX))
    }

    fn tracks_page(
        &self,
        order: TrackListOrder,
        offset: usize,
        limit: usize,
    ) -> Result<Page<Track>, StoreError> {
        self.read_page(|conn| {
            let total = Self::track_count_on(conn)?;
            let rows = Self::tracks_window_on(conn, order, offset, limit)?;
            Ok((total, rows))
        })
    }

    /// Every Track id, path-ascending — the canonical flat ordering
    /// (ADR 0003) Queue Fill loads into the Playback Queue.
    fn all_track_ids(&self) -> Result<Vec<TrackId>, StoreError> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare("SELECT path FROM tracks ORDER BY path ASC")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0).map(TrackId))?;
            rows.collect()
        })
        .map_err(|e| op_error("failed to list track ids", e))
    }

    fn search_page(
        &self,
        query: &str,
        order: TrackListOrder,
        offset: usize,
        limit: usize,
    ) -> Result<Page<Track>, StoreError> {
        self.read_page(|conn| {
            let total = Self::search_count_on(conn, query)?;
            let rows = Self::search_window_on(conn, query, order, offset, limit)?;
            Ok((total, rows))
        })
    }

    // --- Custom Smart Playlist reads (rule trees as SQL) ------------------

    fn custom_smart_playlist_page(
        &self,
        tree: &RuleTree,
        order: TrackListOrder,
        needle: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<Page<Track>, StoreError> {
        // Compiled **outside** the connection, on purpose. A tree this build
        // cannot read — an unknown field id, an operator its field does not
        // permit, an empty Box, a tree wider than the engine can bind — is
        // refused by the compiler with its own reason before a single character
        // of SQL is prepared, and never reaches a read that would have to
        // explain the failure as a page. Nothing here chunks or splits a
        // predicate to get under a ceiling either: half a predicate answers a
        // different question than the one the listener wrote.
        let predicate = rule_sql::compile(tree, needle)?;
        self.read_page(|conn| {
            let total = Self::rule_tree_count_on(conn, &predicate)?;
            let rows = Self::rule_tree_window_on(conn, &predicate, order, offset, limit)?;
            Ok((total, rows))
        })
    }

    /// Every artist name-ascending (byte-wise, matching the former UI sort
    /// over the in-memory mirror), each carrying its album keys in canonical
    /// browsing order. Two ordered reads; grouping happens in Rust so the
    /// per-artist album order survives.
    fn all_artists(&self) -> Result<Vec<Artist>, StoreError> {
        self.with_connection(|conn| {
            // Album rows arrive grouped by artist (first sort key) and in
            // canonical order within each artist: year descending with
            // missing years last, then title ascending — byte-wise, exactly
            // like the former Rust `cmp` sorts.
            let mut stmt = conn.prepare(
                "SELECT album_artist, title FROM albums
                 ORDER BY album_artist ASC, COALESCE(year, 0) DESC, title ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            let mut keys_by_artist: HashMap<String, Vec<String>> = HashMap::new();
            for row in rows {
                let (artist, title) = row?;
                keys_by_artist
                    .entry(artist.clone())
                    .or_default()
                    .push(format!("{artist} - {title}"));
            }

            let mut stmt = conn.prepare("SELECT name FROM artists ORDER BY name ASC")?;
            let names = stmt
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(names
                .into_iter()
                .map(|name| Artist {
                    albums: keys_by_artist.remove(&name).unwrap_or_default(),
                    name,
                })
                .collect())
        })
        .map_err(|e| op_error("failed to list artists", e))
    }

    /// One artist's albums newest-first (missing year last) then title,
    /// each with its track ids in album-track order so an expanded artist
    /// renders without per-album queries.
    fn artist_albums(&self, artist: &str) -> Result<Vec<Album>, StoreError> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare(
                "SELECT title, year, genre FROM albums
                 WHERE album_artist = ?1
                 ORDER BY COALESCE(year, 0) DESC, title ASC",
            )?;
            let mut albums: Vec<Album> = stmt
                .query_map([artist], |row| {
                    Ok(Album {
                        artist: artist.to_string(),
                        title: row.get(0)?,
                        year: narrow_u32(row.get(1)?),
                        genre: row.get(2)?,
                        tracks: Vec::new(),
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;

            // Membership arrives globally ordered by number-then-path;
            // appending per album preserves that order inside each album.
            let mut stmt = conn.prepare(&format!(
                "SELECT album_title_key, path FROM tracks
                 WHERE album_artist_key = ?1
                 ORDER BY {ALBUM_TRACK_ORDER_SQL}"
            ))?;
            let members = stmt.query_map([artist], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            let mut membership: HashMap<String, Vec<TrackId>> = HashMap::new();
            for member in members {
                let (title, path) = member?;
                membership.entry(title).or_default().push(TrackId(path));
            }
            for album in &mut albums {
                if let Some(ids) = membership.get(&album.title) {
                    album.tracks.clone_from(ids);
                }
            }
            Ok(albums)
        })
        .map_err(|e| op_error("failed to list artist albums", e))
    }

    /// One album's tracks in full: track number ascending with missing
    /// numbers first (the legacy `unwrap_or(0)` slot), path tiebreak.
    fn album_tracks(
        &self,
        album_artist: &str,
        album_title: &str,
    ) -> Result<Vec<Track>, StoreError> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {TRACK_COLUMNS} FROM tracks
                 WHERE album_artist_key = ?1 AND album_title_key = ?2
                 ORDER BY {ALBUM_TRACK_ORDER_SQL}"
            ))?;
            let rows =
                stmt.query_map(rusqlite::params![album_artist, album_title], track_from_row)?;
            rows.collect()
        })
        .map_err(|e| op_error("failed to list album tracks", e))
    }

    /// The Library-count totals in one query: scalar subselects over
    /// tracks, artists, and albums, with the genre count matching
    /// [`Self::genre_counts`] semantics (distinct non-empty per-track
    /// genre entries — semicolon-separated tags count once per entry).
    fn library_counts(&self) -> Result<LibraryCounts, StoreError> {
        self.with_connection(|conn| {
            let (tracks, artists, albums): (i64, i64, i64) = conn.query_row(
                "SELECT
                    (SELECT COUNT(*) FROM tracks),
                    (SELECT COUNT(*) FROM artists),
                    (SELECT COUNT(*) FROM albums)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            // Genre totals cannot be a scalar subselect: the distinct count
            // is over the split entries, so the raw tags aggregate in Rust.
            let mut stmt =
                conn.prepare(&format!("SELECT genre FROM tracks WHERE {HAS_GENRE_SQL}"))?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut genres = std::collections::HashSet::new();
            for row in rows {
                for segment in genre_segments(&row?) {
                    genres.insert(segment.to_string());
                }
            }
            Ok(LibraryCounts {
                tracks: usize::try_from(tracks).expect("a track count fits in usize"),
                artists: usize::try_from(artists).expect("an artist count fits in usize"),
                albums: usize::try_from(albums).expect("an album count fits in usize"),
                genres: genres.len(),
            })
        })
        .map_err(|e| op_error("failed to count the library", e))
    }

    /// Every genre entry name-ascending with its per-track count, aggregated
    /// from the tracks' own genre metadata — semicolon-separated tags count
    /// once per entry (a track tagged `"Rock; Jazz"` contributes one count
    /// to `Rock` and one to `Jazz`). Missing (`NULL`) and empty genre tags
    /// aggregate into nothing; entries sort byte-wise, matching the former
    /// `SQLite` BINARY-collation grouping.
    fn genre_counts(&self) -> Result<Vec<GenreCount>, StoreError> {
        self.with_connection(|conn| {
            // `GROUP BY` over the raw column would keep `"Rock; Jazz"` as one
            // row; the entries split in Rust instead.
            let mut stmt = conn.prepare(&format!(
                "SELECT genre FROM tracks
                 WHERE {HAS_GENRE_SQL}"
            ))?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            sorted_genre_counts(rows)
        })
        .map_err(|e| op_error("failed to aggregate genres", e))
    }

    /// Artists name-ascending having at least one track with `genre`, each
    /// with the album keys of albums holding at least one matching track.
    /// Two ordered reads over the genre-bearing track rows; the per-track
    /// membership split (`;`-separated entries) happens in Rust so the
    /// per-artist album order survives, mirroring [`Self::all_artists`]. The
    /// JOIN against albums supplies the canonical ordering columns;
    /// consecutive-dedup collapses multi-track albums.
    fn artists_in_genre(&self, genre: &str) -> Result<Vec<Artist>, StoreError> {
        self.with_connection(|conn| {
            // No `DISTINCT`: the genre match is per track, so the SQL keeps
            // every row and the filtered stream dedups below. SQL ordering
            // keeps one album's rows contiguous, so the dedup preserves the
            // canonical artist/album order.
            let mut stmt = conn.prepare(
                "SELECT t.album_artist_key, a.title, t.genre
                 FROM tracks t
                 JOIN albums a ON a.album_artist = t.album_artist_key
                              AND a.title = t.album_title_key
                 WHERE t.genre IS NOT NULL AND t.genre != ''
                 ORDER BY t.album_artist_key ASC, COALESCE(a.year, 0) DESC, a.title ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            let mut keys_by_artist: HashMap<String, Vec<String>> = HashMap::new();
            let mut last_key: Option<(String, String)> = None;
            for row in rows {
                let (artist, title, stored_genre) = row?;
                if !genre_contains(&stored_genre, genre) {
                    continue;
                }
                let key = (artist.clone(), title);
                if last_key.as_ref() == Some(&key) {
                    continue;
                }
                last_key = Some(key.clone());
                keys_by_artist
                    .entry(artist)
                    .or_default()
                    .push(format!("{} - {}", key.0, key.1));
            }

            let mut stmt = conn.prepare(&format!(
                "SELECT DISTINCT album_artist_key FROM tracks
                 WHERE {HAS_GENRE_SQL}
                 ORDER BY album_artist_key ASC"
            ))?;
            let names = stmt
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            let mut artists = Vec::new();
            for name in names {
                if let Some(albums) = keys_by_artist.remove(&name) {
                    artists.push(Artist { name, albums });
                }
            }
            Ok(artists)
        })
        .map_err(|e| op_error("failed to list genre artists", e))
    }

    /// One artist's albums holding at least one track with `genre`, in
    /// canonical browsing order, each carrying only its matching track ids
    /// in album-track order. Mirrors [`Self::artist_albums`] with the genre
    /// filter applied to the membership read — membership is the split
    /// (`;`-separated) per-track entries, matched in Rust; albums left with
    /// no matching track are dropped.
    fn artist_albums_in_genre(&self, artist: &str, genre: &str) -> Result<Vec<Album>, StoreError> {
        self.with_connection(|conn| {
            // No `EXISTS` subquery: the per-track genre membership is split
            // in Rust below, so this lists the artist's albums unconditionally
            // and the final filtering keeps only those with a matching track.
            let mut stmt = conn.prepare(
                "SELECT title, year, genre FROM albums
                 WHERE album_artist = ?1
                 ORDER BY COALESCE(year, 0) DESC, title ASC",
            )?;
            let mut albums: Vec<Album> = stmt
                .query_map(rusqlite::params![artist], |row| {
                    Ok(Album {
                        artist: artist.to_string(),
                        title: row.get(0)?,
                        year: narrow_u32(row.get(1)?),
                        genre: row.get(2)?,
                        tracks: Vec::new(),
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;

            // Matching membership arrives globally ordered by number-then-
            // path; appending per album preserves that order inside each
            // album.
            let mut stmt = conn.prepare(&format!(
                "SELECT album_title_key, path, genre FROM tracks
                 WHERE album_artist_key = ?1 AND {HAS_GENRE_SQL}
                 ORDER BY {ALBUM_TRACK_ORDER_SQL}"
            ))?;
            let members = stmt.query_map(rusqlite::params![artist], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            let mut membership: HashMap<String, Vec<TrackId>> = HashMap::new();
            for member in members {
                let (title, path, stored_genre) = member?;
                if genre_contains(&stored_genre, genre) {
                    membership.entry(title).or_default().push(TrackId(path));
                }
            }
            albums.retain(|album| membership.contains_key(&album.title));
            for album in &mut albums {
                album.tracks.clone_from(&membership[&album.title]);
            }
            Ok(albums)
        })
        .map_err(|e| op_error("failed to list artist albums in genre", e))
    }

    /// One album's tracks with `genre`: track number ascending with missing
    /// numbers first, path tiebreak — the canonical album-track order under
    /// the genre filter. The per-track membership split (`;`-separated
    /// entries) happens in Rust on the genre-bearing rows.
    fn album_tracks_in_genre(
        &self,
        album_artist: &str,
        album_title: &str,
        genre: &str,
    ) -> Result<Vec<Track>, StoreError> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {TRACK_COLUMNS} FROM tracks
                 WHERE album_artist_key = ?1 AND album_title_key = ?2
                   AND {HAS_GENRE_SQL}
                 ORDER BY {ALBUM_TRACK_ORDER_SQL}"
            ))?;
            let rows =
                stmt.query_map(rusqlite::params![album_artist, album_title], track_from_row)?;
            let tracks = rows.collect::<Result<Vec<_>, _>>()?;
            Ok(tracks
                .into_iter()
                .filter(|track| {
                    track
                        .metadata
                        .genre
                        .as_deref()
                        .is_some_and(|stored| genre_contains(stored, genre))
                })
                .collect())
        })
        .map_err(|e| op_error("failed to list album tracks in genre", e))
    }

    // --- Entity hit reads (search across Library sections) ------------------

    // Sliced implementations: each read lands here behind its failing
    // store test (search-across-library-entity-columns issue 01).

    fn hit_albums_page(
        &self,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Page<Album>, StoreError> {
        self.read_page(|conn| {
            let total = Self::hit_albums_count_on(conn, query)?;
            let rows = Self::hit_albums_window_on(conn, query, offset, limit)?;
            Ok((total, rows))
        })
    }

    fn hit_artists_page(
        &self,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Page<Artist>, StoreError> {
        self.read_page(|conn| {
            let total = Self::hit_artists_count_on(conn, query)?;
            let rows = Self::hit_artists_window_on(conn, query, offset, limit)?;
            Ok((total, rows))
        })
    }

    fn album_hit_tracks(
        &self,
        album_artist: &str,
        album_title: &str,
        query: &str,
    ) -> Result<Vec<Track>, StoreError> {
        self.with_connection(|conn| {
            let needle = query.to_lowercase();
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {TRACK_COLUMNS} FROM tracks
                 WHERE album_artist_key = ?1 AND album_title_key = ?2
                   AND instr(search_text, ?3) > 0
                 ORDER BY {ALBUM_TRACK_ORDER_SQL}"
            ))?;
            let rows = stmt.query_map(
                rusqlite::params![album_artist, album_title, needle],
                track_from_row,
            )?;
            rows.collect()
        })
        .map_err(|e| op_error("failed to list album hit tracks", e))
    }

    fn album_is_name_hit(
        &self,
        album_artist: &str,
        album_title: &str,
        query: &str,
    ) -> Result<bool, StoreError> {
        self.with_connection(|conn| {
            let needle = query.to_lowercase();
            let hit: i64 = conn
                .prepare_cached(
                    "SELECT EXISTS(
                        SELECT 1 FROM albums
                        WHERE album_artist = ?1 AND title = ?2
                          AND (instr(album_artist_lower, ?3) > 0
                               OR instr(title_lower, ?3) > 0)
                     )",
                )?
                .query_row(
                    rusqlite::params![album_artist, album_title, needle],
                    |row| row.get(0),
                )?;
            Ok(hit > 0)
        })
        .map_err(|e| op_error("failed to check album name hit", e))
    }

    fn artist_is_name_hit(&self, artist: &str, query: &str) -> Result<bool, StoreError> {
        self.with_connection(|conn| {
            let needle = query.to_lowercase();
            let hit: i64 = conn
                .prepare_cached(
                    "SELECT EXISTS(
                         SELECT 1 FROM artists
                         WHERE name = ?1 AND instr(name_lower, ?2) > 0
                      )",
                )?
                .query_row(rusqlite::params![artist, needle], |row| row.get(0))?;
            Ok(hit > 0)
        })
        .map_err(|e| op_error("failed to check artist name hit", e))
    }

    fn hit_albums_in_genre(
        &self,
        genre: &str,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<Album>, StoreError> {
        self.with_connection(|conn| {
            let needle = query.to_lowercase();
            let mut albums = Self::genre_scoped_hit_albums(conn, genre, &needle)?;
            albums = albums.into_iter().skip(offset).take(limit).collect();
            Self::attach_genre_hit_track_ids(conn, genre, &needle, &mut albums)?;
            Ok(albums)
        })
        .map_err(|e| op_error("failed to list hit albums in genre", e))
    }

    fn hit_artists_in_genre(
        &self,
        genre: &str,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<Artist>, StoreError> {
        self.with_connection(|conn| {
            let needle = query.to_lowercase();
            // Group the genre-scoped hit albums by artist; the canonical
            // album ordering keeps each artist's keys canonical, so only the
            // name-ascending sort of the artists themselves remains.
            let mut keys_by_artist: HashMap<String, Vec<String>> = HashMap::new();
            for album in Self::genre_scoped_hit_albums(conn, genre, &needle)? {
                keys_by_artist
                    .entry(album.artist.clone())
                    .or_default()
                    .push(format!("{} - {}", album.artist, album.title));
            }
            let mut names: Vec<String> = keys_by_artist.keys().cloned().collect();
            names.sort();
            Ok(names
                .into_iter()
                .skip(offset)
                .take(limit)
                .map(|name| Artist {
                    albums: keys_by_artist.remove(&name).unwrap_or_default(),
                    name,
                })
                .collect())
        })
        .map_err(|e| op_error("failed to list hit artists in genre", e))
    }

    fn album_hit_tracks_in_genre(
        &self,
        album_artist: &str,
        album_title: &str,
        genre: &str,
        query: &str,
    ) -> Result<Vec<Track>, StoreError> {
        self.with_connection(|conn| {
            let needle = query.to_lowercase();
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {TRACK_COLUMNS} FROM tracks
                 WHERE album_artist_key = ?1 AND album_title_key = ?2
                   AND instr(search_text, ?3) > 0
                   AND {HAS_GENRE_SQL}
                 ORDER BY {ALBUM_TRACK_ORDER_SQL}"
            ))?;
            let rows = stmt.query_map(
                rusqlite::params![album_artist, album_title, needle],
                track_from_row,
            )?;
            let tracks = rows.collect::<Result<Vec<_>, _>>()?;
            Ok(tracks
                .into_iter()
                .filter(|track| {
                    track
                        .metadata
                        .genre
                        .as_deref()
                        .is_some_and(|stored| genre_contains(stored, genre))
                })
                .collect())
        })
        .map_err(|e| op_error("failed to list album hit tracks in genre", e))
    }

    fn hit_genre_counts(&self, query: &str) -> Result<Vec<GenreCount>, StoreError> {
        self.with_connection(|conn| {
            let needle = query.to_lowercase();
            // Exactly `genre_counts` semantics over the hit subset: the SQL
            // keeps every hit genre-bearing track, the segments split in Rust.
            let mut stmt = conn.prepare(&format!(
                "SELECT genre FROM tracks
                 WHERE instr(search_text, ?1) > 0
                   AND {HAS_GENRE_SQL}"
            ))?;
            let rows = stmt.query_map([needle], |row| row.get::<_, String>(0))?;
            sorted_genre_counts(rows)
        })
        .map_err(|e| op_error("failed to aggregate hit genres", e))
    }

    // --- Paged browse reads (paginate-browse-columns) ----------------------
    //
    // Bounded windows + authoritative totals for the browse columns and the
    // genre drill-downs, ordered purely in SQL. The `direction` lands in the
    // `ORDER BY` so page offsets stay aligned when the sort reverses.

    fn artists_page(
        &self,
        direction: SortDirection,
        offset: usize,
        limit: usize,
    ) -> Result<Page<Artist>, StoreError> {
        self.read_page(|conn| {
            let total = Self::artists_count_on(conn)?;
            let rows = Self::artists_window_on(conn, direction, offset, limit)?;
            Ok((total, rows))
        })
    }

    fn albums_page(
        &self,
        direction: SortDirection,
        offset: usize,
        limit: usize,
    ) -> Result<Page<Album>, StoreError> {
        self.read_page(|conn| {
            let total = Self::albums_count_on(conn)?;
            let rows = Self::albums_window_on(conn, direction, offset, limit)?;
            Ok((total, rows))
        })
    }

    fn genres_page(
        &self,
        direction: SortDirection,
        offset: usize,
        limit: usize,
    ) -> Result<Page<GenreCount>, StoreError> {
        self.read_page(|conn| {
            let total = Self::genres_count_on(conn)?;
            let rows = Self::genres_window_on(conn, direction, offset, limit)?;
            Ok((total, rows))
        })
    }

    fn artists_in_genre_page(
        &self,
        genre: &str,
        direction: SortDirection,
        offset: usize,
        limit: usize,
    ) -> Result<Page<Artist>, StoreError> {
        self.read_page(|conn| {
            let total = Self::artists_in_genre_count_on(conn, genre)?;
            let rows = Self::artists_in_genre_window_on(conn, genre, direction, offset, limit)?;
            Ok((total, rows))
        })
    }

    fn artist_albums_in_genre_page(
        &self,
        artist: &str,
        genre: &str,
        direction: SortDirection,
        offset: usize,
        limit: usize,
    ) -> Result<Page<Album>, StoreError> {
        self.read_page(|conn| {
            let total = Self::artist_albums_in_genre_count_on(conn, artist, genre)?;
            let rows = Self::artist_albums_in_genre_window_on(
                conn, artist, genre, direction, offset, limit,
            )?;
            Ok((total, rows))
        })
    }

    /// Escaped prefix existence check over stored track paths.
    fn folder_has_audio(&self, folder: &std::path::Path) -> Result<bool, StoreError> {
        let params = folder_prefix_params(&folder.to_string_lossy());
        self.with_connection(|conn| {
            let exists: i64 = conn
                .prepare_cached(&format!(
                    "SELECT EXISTS(SELECT 1 FROM tracks WHERE {FOLDER_PREFIX_SQL})"
                ))?
                .query_row(rusqlite::params![params[0], params[1], params[2]], |row| {
                    row.get(0)
                })?;
            Ok(exists > 0)
        })
        .map_err(|e| op_error("folder probe failed", e))
    }

    /// Escaped prefix match combined with the flat search's literal
    /// substring semantics over the derived lowercased search text.
    fn folder_has_search_match(
        &self,
        folder: &std::path::Path,
        query: &str,
    ) -> Result<bool, StoreError> {
        let needle = query.to_lowercase();
        let params = folder_prefix_params(&folder.to_string_lossy());
        self.with_connection(|conn| {
            let exists: i64 = conn
                .prepare_cached(&format!(
                    "SELECT EXISTS(
                        SELECT 1 FROM tracks
                        WHERE {FOLDER_PREFIX_SQL} AND instr(search_text, ?4) > 0
                     )"
                ))?
                .query_row(
                    rusqlite::params![params[0], params[1], params[2], needle],
                    |row| row.get(0),
                )?;
            Ok(exists > 0)
        })
        .map_err(|e| op_error("folder search failed", e))
    }

    /// How many tracks live under `folder` (component-wise path prefix,
    /// exactly like [`Self::track_ids_in_folder_tree`]'s membership) — the
    /// per-music-folder count the Settings Library pane shows. One scalar
    /// `COUNT` over the escaped prefix match; a sibling sharing a
    /// byte-prefix (`a` vs `ab`) never matches.
    fn folder_track_count(&self, folder: &std::path::Path) -> Result<usize, StoreError> {
        self.with_connection(|conn| {
            let params = folder_prefix_params(&folder.to_string_lossy());
            conn.query_row(
                &format!("SELECT COUNT(*) FROM tracks WHERE {FOLDER_PREFIX_SQL}"),
                rusqlite::params![params[0], params[1], params[2]],
                |row| {
                    Ok(usize::try_from(row.get::<_, i64>(0)?)
                        .expect("a folder track count fits in usize"))
                },
            )
        })
        .map_err(|e| op_error("failed to count folder tracks", e))
    }

    /// The last completed full library scan's summary from the store's
    /// metadata table. `None` when no scan has ever completed. Values
    /// written by earlier builds carry only the finished nanos — they parse
    /// as zero counts (nothing was recorded about them).
    fn last_full_scan(&self) -> Result<Option<FullScanSummary>, StoreError> {
        self.with_connection(|conn| {
            conn.query_row(
                "SELECT value FROM store_metadata WHERE key = 'last_full_scan'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map(|stamp| {
                stamp.map(|text| {
                    let mut parts = text.split(':');
                    let nanos: i64 = parts
                        .next()
                        .unwrap_or_default()
                        .parse()
                        .expect("a stored scan stamp starts with an integer");
                    let mut count = |fallback: usize| {
                        parts
                            .next()
                            .and_then(|part| part.parse::<usize>().ok())
                            .unwrap_or(fallback)
                    };
                    FullScanSummary {
                        at: system_time_from_nanos(nanos),
                        files: count(0),
                        errors: count(0),
                    }
                })
            })
        })
        .map_err(|e| op_error("failed to read the last-scan summary", e))
    }

    /// Every path under `folder`, then re-sorted in Rust with the exact
    /// component-wise `Path` comparator the former in-memory tree listing
    /// used — byte-wise SQL order can differ around names that continue a
    /// sibling's name with a low byte (`a.b` vs `a\x`).
    fn track_ids_in_folder_tree(
        &self,
        folder: &std::path::Path,
    ) -> Result<Vec<TrackId>, StoreError> {
        let mut paths = self.folder_paths_under(folder)?;
        paths.sort_by(|a, b| std::path::Path::new(a).cmp(std::path::Path::new(b)));
        Ok(paths.into_iter().map(TrackId).collect())
    }

    /// Tracks whose parent is exactly `folder`. Within one parent directory,
    /// filename byte order equals full-path byte order, so the SQL ordering
    /// reproduces the former number-then-filename sort exactly.
    fn tracks_in_folder(&self, folder: &std::path::Path) -> Result<Vec<Track>, StoreError> {
        let folder_text = folder.to_string_lossy().into_owned();
        let params = folder_prefix_params(&folder_text);
        self.with_connection(|conn| {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {TRACK_COLUMNS} FROM tracks
                 WHERE {FOLDER_PREFIX_SQL}
                   AND length(path) > length(?1) + 1
                   AND instr(substr(path, length(?1) + 2), '\\') = 0
                   AND instr(substr(path, length(?1) + 2), '/') = 0
                 ORDER BY {ALBUM_TRACK_ORDER_SQL}"
            ))?;
            let rows = stmt.query_map(
                rusqlite::params![params[0], params[1], params[2]],
                track_from_row,
            )?;
            rows.collect()
        })
        .map_err(|e| op_error("failed to list folder", e))
    }

    /// Direct child directories with audio. The escaped prefix query yields
    /// every stored path two-or-more levels below `folder`; grouping into
    /// first components happens in Rust so the child set, its dedupe, and
    /// its `PathBuf` ordering replicate the former tree walk exactly. A
    /// first component counts as a directory only when something lives
    /// deeper beneath it — the structural stand-in for the former
    /// `is_dir()` stat, which excluded files sitting directly in `folder`.
    fn subdirs_with_audio(&self, folder: &std::path::Path) -> Result<Vec<PathBuf>, StoreError> {
        let paths = self.folder_paths_under(folder)?;
        let mut seen = std::collections::HashSet::new();
        let mut dirs: Vec<PathBuf> = Vec::new();
        for path in paths {
            let track_path = PathBuf::from(&path);
            let Ok(relative) = track_path.strip_prefix(folder) else {
                continue;
            };
            let mut components = relative.iter();
            let Some(first_component) = components.next() else {
                continue;
            };
            if components.next().is_none() {
                // Only the file itself remains below `folder`: its name is
                // not a child directory.
                continue;
            }
            let child_dir = folder.join(first_component);
            if seen.insert(child_dir.clone()) {
                dirs.push(child_dir);
            }
        }
        dirs.sort();
        Ok(dirs)
    }

    /// Most Played: the play-count filter and primary ordering run in SQL;
    /// the display-title fallback tie-break (file-stem with underscores
    /// turned into spaces) is Rust string logic, so final ordering and the
    /// limit apply in Rust with the exact former comparator. Fetching all
    /// played rows keeps tie handling at the limit boundary faithful.
    fn smart_playlist(
        &self,
        kind: SmartPlaylistKind,
        limit: usize,
    ) -> Result<Vec<Track>, StoreError> {
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        match kind {
            // Exactly the favorited tracks, in the canonical flat ordering
            // (path-ascending, ADR 0003) — a stable order that never
            // depends on insertion or play history.
            SmartPlaylistKind::Favorites => self.with_connection(|conn| {
                let mut stmt = conn.prepare_cached(&format!(
                    "SELECT {TRACK_COLUMNS} FROM tracks
                     WHERE favorite = 1
                     ORDER BY path ASC
                     LIMIT ?1"
                ))?;
                let rows = stmt.query_map([limit_i64], track_from_row)?;
                rows.collect()
            }),
            SmartPlaylistKind::MostPlayed => {
                let mut played: Vec<Track> = self.with_connection(|conn| {
                    let mut stmt = conn.prepare_cached(&format!(
                        "SELECT {TRACK_COLUMNS} FROM tracks WHERE play_count > 0"
                    ))?;
                    let rows = stmt.query_map([], track_from_row)?;
                    rows.collect()
                })?;
                played.sort_by(|a, b| {
                    b.play_count
                        .cmp(&a.play_count)
                        .then_with(|| {
                            a.metadata
                                .display_title(&a.file_path)
                                .cmp(&b.metadata.display_title(&b.file_path))
                        })
                        .then_with(|| a.file_path.cmp(&b.file_path))
                });
                played.truncate(limit);
                Ok(played)
            }
            // Newest first by the stored first-add stamp; missing dates
            // never qualify (the mirror filtered them out entirely).
            SmartPlaylistKind::RecentlyAdded => self.with_connection(|conn| {
                let mut stmt = conn.prepare_cached(&format!(
                    "SELECT {TRACK_COLUMNS} FROM tracks
                     WHERE date_added_nanos IS NOT NULL
                     ORDER BY date_added_nanos DESC, path ASC
                     LIMIT ?1"
                ))?;
                let rows = stmt.query_map([limit_i64], track_from_row)?;
                rows.collect()
            }),
            // Recently Played: newest finished-play first, never-played rows
            // excluded (NULL last_played never qualifies); path tiebreak.
            SmartPlaylistKind::RecentlyPlayed => self.with_connection(|conn| {
                let mut stmt = conn.prepare_cached(&format!(
                    "SELECT {TRACK_COLUMNS} FROM tracks
                     WHERE last_played_nanos IS NOT NULL
                     ORDER BY last_played_nanos DESC, path ASC
                     LIMIT ?1"
                ))?;
                let rows = stmt.query_map([limit_i64], track_from_row)?;
                rows.collect()
            }),
            // Path-ascending unplayed list.
            SmartPlaylistKind::NeverPlayed => self.with_connection(|conn| {
                let mut stmt = conn.prepare_cached(&format!(
                    "SELECT {TRACK_COLUMNS} FROM tracks
                     WHERE play_count = 0
                     ORDER BY path ASC
                     LIMIT ?1"
                ))?;
                let rows = stmt.query_map([limit_i64], track_from_row)?;
                rows.collect()
            }),
            // Longest-unheard gems (older than the threshold, or stamped in
            // the future — the mirror treated clock anomalies as "very old")
            // followed by never-played tracks in path order. The composite
            // key groups gems before unheard rows; within unheard rows every
            // timestamp is NULL so the path decides.
            SmartPlaylistKind::LostGems => {
                let now_nanos = nanos_from_system_time(SystemTime::now());
                let threshold_nanos =
                    i64::try_from(LOST_GEMS_THRESHOLD.as_nanos()).unwrap_or(i64::MAX);
                let cutoff = now_nanos.saturating_sub(threshold_nanos);
                self.with_connection(|conn| {
                    let mut stmt = conn.prepare_cached(&format!(
                        "SELECT {TRACK_COLUMNS} FROM tracks
                         WHERE last_played_nanos IS NULL
                            OR last_played_nanos < ?1
                            OR last_played_nanos > ?2
                         ORDER BY (last_played_nanos IS NULL) ASC,
                                  last_played_nanos ASC,
                                  path ASC
                         LIMIT ?3"
                    ))?;
                    let rows = stmt.query_map(
                        rusqlite::params![cutoff, now_nanos, limit_i64],
                        track_from_row,
                    )?;
                    rows.collect()
                })
            }
        }
        .map_err(|e| op_error("smart playlist query failed", e))
    }

    /// Every smart playlist's unbounded total, in [`SmartPlaylistKind::ALL`]
    /// order. Each count runs the matching [`Self::smart_playlist`]
    /// membership filter as a scalar `COUNT` (no `LIMIT`); `Lost Gems`
    /// compares against the current clock like the list itself.
    fn smart_list_counts(&self) -> Result<Vec<(SmartPlaylistKind, usize)>, StoreError> {
        self.with_connection(|conn| {
            let scalar = |sql: &str| -> rusqlite::Result<usize> {
                conn.query_row(sql, [], |row| {
                    Ok(usize::try_from(row.get::<_, i64>(0)?)
                        .expect("a smart list count fits in usize"))
                })
            };
            let favorites = scalar("SELECT COUNT(*) FROM tracks WHERE favorite = 1")?;
            let recently_added =
                scalar("SELECT COUNT(*) FROM tracks WHERE date_added_nanos IS NOT NULL")?;
            let most_played = scalar("SELECT COUNT(*) FROM tracks WHERE play_count > 0")?;
            let recently_played =
                scalar("SELECT COUNT(*) FROM tracks WHERE last_played_nanos IS NOT NULL")?;
            let never_played = scalar("SELECT COUNT(*) FROM tracks WHERE play_count = 0")?;

            let now_nanos = nanos_from_system_time(SystemTime::now());
            let threshold_nanos = i64::try_from(LOST_GEMS_THRESHOLD.as_nanos()).unwrap_or(i64::MAX);
            let cutoff = now_nanos.saturating_sub(threshold_nanos);
            let lost_gems = conn.query_row(
                "SELECT COUNT(*) FROM tracks
                 WHERE last_played_nanos IS NULL
                    OR last_played_nanos < ?1
                    OR last_played_nanos > ?2",
                rusqlite::params![cutoff, now_nanos],
                |row| {
                    Ok(usize::try_from(row.get::<_, i64>(0)?)
                        .expect("a smart list count fits in usize"))
                },
            )?;

            Ok(vec![
                (SmartPlaylistKind::Favorites, favorites),
                (SmartPlaylistKind::RecentlyAdded, recently_added),
                (SmartPlaylistKind::MostPlayed, most_played),
                (SmartPlaylistKind::RecentlyPlayed, recently_played),
                (SmartPlaylistKind::NeverPlayed, never_played),
                (SmartPlaylistKind::LostGems, lost_gems),
            ])
        })
        .map_err(|e| op_error("smart list counts failed", e))
    }

    /// At most `limit` distinct values of the pickable text column behind
    /// `field_id`, byte-wise ascending.
    ///
    /// Two shapes, chosen by what the column stores:
    ///
    /// * `genre` holds a `;`-separated set and a Rule tests one whole
    ///   *segment*, so the pickable values are the tag's trimmed entries.
    ///   SQLite splits them in a recursive CTE so the dedup, the order and
    ///   the `LIMIT` all land in the store — splitting in Rust could only
    ///   bound the answer after reading every tag in the Library. The
    ///   split's trim-and-drop-empty rule mirrors [`genre_segments`], the
    ///   aggregate the genre listing already splits with, so a picked value
    ///   is always a value the genre filter can actually answer for.
    /// * Every other pickable text column is single-valued, so
    ///   `SELECT DISTINCT` over it answers directly. `TRIM(col) <> ''`
    ///   excludes an absent value however it arrived — `NULL`, `''` or a
    ///   whitespace-only tag — so no picker entry is ever blank, while the
    ///   value handed back stays verbatim, because that is what the Rule's
    ///   `is` test compares the column against.
    ///
    /// The column name comes from [`FIELD_COLUMNS`](super::field_columns::FIELD_COLUMNS)
    /// and nowhere else: `field_id` is only ever a lookup key into that table,
    /// and an id the table does not catalogue as a text field is rejected here,
    /// before a single SQL character is built. `limit` is the only other thing
    /// reaching the query, and it arrives as a bound parameter.
    ///
    /// Ordering is ascending byte-wise (`SQLite` `BINARY`), the order
    /// [`Self::genre_counts`] and [`Self::all_artists`] already answer their
    /// lists with, so a picker list and the listing it echoes never disagree
    /// and a bounded answer is a deterministic *prefix* of the full one rather
    /// than an arbitrary sample. No `DISTINCT` read here is index-backed: the
    /// schema carries no indexes for these columns, which is why each list
    /// runs once when a picker opens rather than on a per-frame path.
    fn picker_texts(&self, field_id: &str, limit: usize) -> Result<Vec<String>, StoreError> {
        let Some(entry) = picker_column(field_id, ValueType::Text) else {
            return Err(StoreError::InvalidOperation(format!(
                "field {field_id:?} names no pickable text column"
            )));
        };
        let column = entry.column;
        let sql = if is_genre_set(field_id) {
            // `tagged` narrows to the genre-bearing rows first, then `split`
            // peels one `;`-delimited segment per step: seeding with a trailing
            // `;` means every real segment — last one included — is emitted,
            // and `rest` shrinks by at least the delimiter each step, so the
            // recursion always terminates.
            format!(
                "WITH RECURSIVE
                     tagged(genre) AS (SELECT genre FROM tracks WHERE {HAS_GENRE_SQL}),
                     split(segment, rest) AS (
                         SELECT '', genre || ';' FROM tagged
                         UNION ALL
                         SELECT substr(rest, 1, instr(rest, ';') - 1),
                                substr(rest, instr(rest, ';') + 1)
                         FROM split WHERE rest <> ''
                     )
                 SELECT DISTINCT trim(segment) FROM split
                 WHERE trim(segment) <> ''
                 ORDER BY trim(segment) ASC
                 LIMIT ?1"
            )
        } else {
            format!(
                "SELECT DISTINCT {column} FROM tracks
                 WHERE {column} IS NOT NULL AND TRIM({column}) <> ''
                 ORDER BY {column} ASC
                 LIMIT ?1"
            )
        };
        self.with_connection(|conn| {
            let mut stmt = conn.prepare_cached(&sql)?;
            let rows = stmt.query_map(
                rusqlite::params![i64::try_from(limit).unwrap_or(i64::MAX)],
                |row| row.get::<_, String>(0),
            )?;
            rows.collect()
        })
        .map_err(|e| op_error("picker text read failed", e))
    }

    /// At most `limit` distinct values of the pickable numeric column behind
    /// `field_id`, ascending. `IS NOT NULL` is the whole absence test here: a
    /// stored `0` is a present value and is offered like any other. Same
    /// column-table-only interpolation, same bound parameter, and the same
    /// one-open-per-picker cadence as [`Self::picker_texts`].
    fn picker_numbers(&self, field_id: &str, limit: usize) -> Result<Vec<i64>, StoreError> {
        let Some(entry) = picker_column(field_id, ValueType::Number) else {
            return Err(StoreError::InvalidOperation(format!(
                "field {field_id:?} names no pickable numeric column"
            )));
        };
        let column = entry.column;
        let sql = format!(
            "SELECT DISTINCT {column} FROM tracks
             WHERE {column} IS NOT NULL
             ORDER BY {column} ASC
             LIMIT ?1"
        );
        self.with_connection(|conn| {
            let mut stmt = conn.prepare_cached(&sql)?;
            let rows = stmt.query_map(
                rusqlite::params![i64::try_from(limit).unwrap_or(i64::MAX)],
                |row| row.get::<_, i64>(0),
            )?;
            rows.collect()
        })
        .map_err(|e| op_error("picker number read failed", e))
    }

    /// One acquisition, three tables: the playlist's Root Box, every nested Rule
    /// Box and every Rule, in the stored sibling order, with any Rule this build
    /// cannot read reported beside the tree.
    ///
    /// Body lives in [`super::smart_playlist_tree`] with the writes that produce
    /// the rows it reads.
    fn smart_playlist_tree(
        &self,
        id: &PlaylistId,
    ) -> Result<Option<SmartPlaylistTree>, StoreError> {
        self.read_smart_playlist_tree(id)
    }

    /// One bounded read of the `smart_playlists` row list: id, name, and the
    /// creation stamp, ordered by what the save path wrote. `created_at` is
    /// first because it is the listener's creation order; `rowid` breaks a
    /// same-stamp tie in insertion order, so the answer is a total order even
    /// when two lists land on one clock tick. A save-in-place and a rename
    /// move neither, which is what makes this the enumeration the sidebar and
    /// the Settings page's list column can key a stable row order on.
    fn custom_smart_playlists(&self) -> Result<Vec<CustomSmartPlaylist>, StoreError> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT id, name, created_at FROM smart_playlists
                 ORDER BY created_at ASC, rowid ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(CustomSmartPlaylist {
                    id: PlaylistId(row.get::<_, String>(0)?),
                    name: row.get::<_, String>(1)?,
                    created_at: system_time_from_nanos(row.get::<_, i64>(2)?),
                })
            })?;
            rows.collect()
        })
        .map_err(|e| op_error("failed to list the Custom Smart Playlists", e))
    }
}

impl SqliteStore {
    /// Total stored Tracks on an already-held connection. A Listing Page
    /// calls this instead of `LibraryQueryStore::track_count`, which would
    /// take the non-reentrant connection lock a second time.
    fn track_count_on(conn: &Connection) -> rusqlite::Result<usize> {
        conn.query_row("SELECT COUNT(*) FROM tracks", [], |row| {
            row.get::<_, i64>(0)
        })
        .map(count_usize)
    }

    /// One window on an already-held connection, in `order`'s `ORDER BY`. A
    /// Listing Page calls this instead of a public method — the connection
    /// lock is not reentrant.
    fn tracks_window_on(
        conn: &Connection,
        order: TrackListOrder,
        offset: usize,
        limit: usize,
    ) -> rusqlite::Result<Vec<Track>> {
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {TRACK_COLUMNS} FROM tracks ORDER BY {} LIMIT ?1 OFFSET ?2",
            order.order_by()
        ))?;
        let rows = stmt.query_map(
            rusqlite::params![
                i64::try_from(limit).unwrap_or(i64::MAX),
                i64::try_from(offset).unwrap_or(i64::MAX),
            ],
            track_from_row,
        )?;
        rows.collect()
    }

    /// Every stored track path under `folder` via [`FOLDER_PREFIX_SQL`] —
    /// including the folder's own exact path when one exists, mirroring
    /// `Path::starts_with`. Callers that must not see it skip it while
    /// grouping (`subdirs_with_audio` drops empty remainders).
    fn folder_paths_under(&self, folder: &std::path::Path) -> Result<Vec<String>, StoreError> {
        let params = folder_prefix_params(&folder.to_string_lossy());
        self.with_connection(|conn| {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT path FROM tracks WHERE {FOLDER_PREFIX_SQL}"
            ))?;
            let rows = stmt
                .query_map(rusqlite::params![params[0], params[1], params[2]], |row| {
                    row.get::<_, String>(0)
                })?;
            rows.collect()
        })
        .map_err(|e| op_error("folder listing failed", e))
    }

    /// One Listing Page, both halves read on the connection this method holds
    /// for its whole duration — that single acquisition is what makes the total
    /// and the window one fact. `read` must not call back through
    /// [`LibraryQueryStore`]: the lock is non-reentrant. Which generation the
    /// caller caches the page at is the Session Projection's business.
    fn read_page<T>(
        &self,
        read: impl FnOnce(&Connection) -> rusqlite::Result<(usize, Vec<T>)>,
    ) -> Result<Page<T>, StoreError> {
        let conn = self.conn.lock_or_recover();
        let (total, rows) =
            read(&conn).map_err(|e| op_error("failed to read a listing page", e))?;
        Ok(Page::new(total, rows))
    }

    /// Match count for [`Self::search_window_on`] on an already-held connection.
    fn search_count_on(conn: &Connection, query: &str) -> rusqlite::Result<usize> {
        let needle = query.to_lowercase();
        conn.query_row(
            "SELECT COUNT(*) FROM tracks WHERE instr(search_text, ?1) > 0",
            [needle],
            |row| row.get::<_, i64>(0),
        )
        .map(count_usize)
    }

    /// One search window on an already-held connection, in `order`'s
    /// `ORDER BY`.
    fn search_window_on(
        conn: &Connection,
        query: &str,
        order: TrackListOrder,
        offset: usize,
        limit: usize,
    ) -> rusqlite::Result<Vec<Track>> {
        let needle = query.to_lowercase();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {TRACK_COLUMNS} FROM tracks
             WHERE instr(search_text, ?1) > 0
             ORDER BY {} LIMIT ?2 OFFSET ?3",
            order.order_by()
        ))?;
        let rows = stmt.query_map(
            rusqlite::params![
                needle,
                i64::try_from(limit).unwrap_or(i64::MAX),
                i64::try_from(offset).unwrap_or(i64::MAX),
            ],
            track_from_row,
        )?;
        rows.collect()
    }

    /// Total Tracks matching one compiled Rule predicate on an already-held
    /// connection — the counting half of a Custom Smart Playlist's Listing
    /// Page. `WHERE` is the whole of what the tree asked, combined with the
    /// listing's needle by `AND` in the compiler that built it.
    fn rule_tree_count_on(conn: &Connection, predicate: &Predicate) -> rusqlite::Result<usize> {
        let sql = format!("SELECT COUNT(*) FROM tracks WHERE {}", predicate.sql);
        conn.query_row(
            &sql,
            rusqlite::params_from_iter(predicate.params.iter().cloned()),
            |row| row.get::<_, i64>(0),
        )
        .map(count_usize)
    }

    /// One window of the Tracks a compiled Rule predicate matches, in `order`,
    /// on an already-held connection.
    ///
    /// The statement is `prepare`d rather than `prepare_cached`, unlike every
    /// other read here: this SQL text is derived from a listener's tree and is
    /// as long as that tree, so caching it by text would keep one entry per
    /// distinct tree the listener ever opened. The plan is cheap to rebuild at
    /// this size, and a Custom Smart Playlist is opened by a person, not by a
    /// frame loop.
    fn rule_tree_window_on(
        conn: &Connection,
        predicate: &Predicate,
        order: TrackListOrder,
        offset: usize,
        limit: usize,
    ) -> rusqlite::Result<Vec<Track>> {
        let bound = predicate.params.len();
        let sql = format!(
            "SELECT {TRACK_COLUMNS} FROM tracks
             WHERE {}
             ORDER BY {} LIMIT ?{} OFFSET ?{}",
            predicate.sql,
            order.order_by(),
            bound + 1,
            bound + 2
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(predicate.params.iter().cloned().chain([
                Bound::Integer(i64::try_from(limit).unwrap_or(i64::MAX)),
                Bound::Integer(i64::try_from(offset).unwrap_or(i64::MAX)),
            ])),
            track_from_row,
        )?;
        rows.collect()
    }

    /// Albums that hold `genre` and are hits for `needle`, in canonical
    /// browsing order, with empty membership. A genre-scoped hit is an album
    /// holding a `genre`-bearing track (semicolon-separated entries, matched
    /// in Rust) whose album artist or title matches `needle` (a name hit) or
    /// that owns a genre-bearing member-track hit. Shared by the
    /// genre-scoped hit-album and hit-artist reads; the membership fetch is
    /// separate ([`Self::attach_genre_hit_track_ids`]) so the count path
    /// never pays for it.
    fn genre_scoped_hit_albums(
        conn: &Connection,
        genre: &str,
        needle: &str,
    ) -> rusqlite::Result<Vec<Album>> {
        // One pass over the genre-bearing tracks: every (artist, title) that
        // holds `genre`, plus the subset whose search text also hits.
        let mut stmt = conn.prepare(&format!(
            "SELECT album_artist_key, album_title_key, genre, search_text
             FROM tracks
             WHERE {HAS_GENRE_SQL}"
        ))?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        let mut genre_keys: HashSet<(String, String)> = HashSet::new();
        let mut hit_keys: HashSet<(String, String)> = HashSet::new();
        for row in rows {
            let (artist, title, stored_genre, search_text) = row?;
            if genre_contains(&stored_genre, genre) {
                let key = (artist, title);
                genre_keys.insert(key.clone());
                if search_text.contains(needle) {
                    hit_keys.insert(key);
                }
            }
        }

        // The albums pass, in canonical order, filtered in Rust: a
        // genre-scoped hit is a genre-holding album that hits by name or by
        // a genre-bearing member track.
        let mut stmt = conn.prepare(
            "SELECT album_artist, title, year, genre, album_artist_lower, title_lower
             FROM albums
             ORDER BY album_artist ASC, COALESCE(year, 0) DESC, title ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
            ))
        })?;
        let mut albums = Vec::new();
        for row in rows {
            let (artist, title, year, genre, artist_lower, title_lower) = row?;
            let key = (artist.clone(), title.clone());
            if genre_keys.contains(&key)
                && (hit_keys.contains(&key)
                    || artist_lower.contains(needle)
                    || title_lower.contains(needle))
            {
                albums.push(Album {
                    artist,
                    title,
                    year: narrow_u32(year),
                    genre,
                    tracks: Vec::new(),
                });
            }
        }
        Ok(albums)
    }

    /// Fill each album of `albums` with its genre-bearing hit track ids, in
    /// canonical album-track order (the query's hit filter runs in SQL; the
    /// per-track genre membership splits in Rust).
    fn attach_genre_hit_track_ids(
        conn: &Connection,
        genre: &str,
        needle: &str,
        albums: &mut [Album],
    ) -> rusqlite::Result<()> {
        if albums.is_empty() {
            return Ok(());
        }
        let mut stmt = conn.prepare(&format!(
            "SELECT album_artist_key, album_title_key, genre, path
             FROM tracks
             WHERE {HAS_GENRE_SQL}
               AND instr(search_text, ?1) > 0
             ORDER BY album_artist_key ASC, {ALBUM_TRACK_ORDER_SQL}"
        ))?;
        let rows = stmt.query_map([needle], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        let index: HashMap<(String, String), usize> = albums
            .iter()
            .enumerate()
            .map(|(i, album)| ((album.artist.clone(), album.title.clone()), i))
            .collect();
        // The rows arrive grouped by album in canonical album-track order,
        // so appending in row order keeps every album's membership canonical.
        for row in rows {
            let (artist, title, stored_genre, path) = row?;
            if !genre_contains(&stored_genre, genre) {
                continue;
            }
            if let Some(&i) = index.get(&(artist.clone(), title.clone())) {
                albums[i].tracks.push(TrackId(path));
            }
        }
        Ok(())
    }

    /// Total hit albums for [`Self::hit_albums_window_on`] semantics on an
    /// already-held connection. A Listing Page calls this instead of
    /// `LibraryQueryStore::hit_albums_count`, which would take the
    /// non-reentrant connection lock a second time.
    fn hit_albums_count_on(conn: &Connection, query: &str) -> rusqlite::Result<usize> {
        let needle = query.to_lowercase();
        conn.query_row(
            &format!("SELECT COUNT(*) FROM albums a WHERE {ALBUM_HIT_SQL}"),
            [needle],
            |row| row.get::<_, i64>(0),
        )
        .map(count_usize)
    }

    /// One bounded window of hit albums on an already-held connection. A
    /// Listing Page calls this instead of `LibraryQueryStore::hit_albums`.
    fn hit_albums_window_on(
        conn: &Connection,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> rusqlite::Result<Vec<Album>> {
        let needle = query.to_lowercase();
        // One CTE pass: the window of hit albums LEFT JOINed to their hit
        // tracks, so membership arrives in canonical per-album track order
        // and a name-hit album with no matching track still appears. The
        // hit predicate is the union of the album's own name match and a
        // member-track match, both literal `instr` over the
        // write-time-lowercased columns.
        let mut stmt = conn.prepare_cached(&format!(
            "WITH window AS (
                SELECT a.album_artist, a.title, a.year, a.genre
                FROM albums a
                WHERE {ALBUM_HIT_SQL}
                ORDER BY a.album_artist ASC, COALESCE(a.year, 0) DESC, a.title ASC
                LIMIT ?2 OFFSET ?3
             )
             SELECT w.album_artist, w.title, w.year, w.genre,
                    t.album_title_key, t.path
             FROM window w
             LEFT JOIN tracks t
               ON t.album_artist_key = w.album_artist
              AND t.album_title_key = w.title
              AND instr(t.search_text, ?1) > 0
             ORDER BY w.album_artist ASC, COALESCE(w.year, 0) DESC, w.title ASC,
                      COALESCE(t.track_number, 0) ASC, t.path ASC",
        ))?;
        let rows = stmt.query_map(
            rusqlite::params![
                needle,
                i64::try_from(limit).unwrap_or(i64::MAX),
                i64::try_from(offset).unwrap_or(i64::MAX),
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            },
        )?;
        // The window is ordered canonically and the LEFT JOIN keeps one
        // row per hit track, so consecutive album rows group naturally.
        let mut albums: Vec<Album> = Vec::new();
        for row in rows {
            let (artist, title, year, genre, hit_path) = row?;
            push_album_row(&mut albums, artist, title, year, genre, hit_path);
        }
        Ok(albums)
    }

    /// Total hit artists for [`Self::hit_artists_window_on`] semantics on an
    /// already-held connection. A Listing Page calls this instead of
    /// `LibraryQueryStore::hit_artists_count`.
    fn hit_artists_count_on(conn: &Connection, query: &str) -> rusqlite::Result<usize> {
        let needle = query.to_lowercase();
        conn.query_row(
            &format!("SELECT COUNT(*) FROM artists ar WHERE {ARTIST_HIT_SQL}"),
            [needle],
            |row| row.get::<_, i64>(0),
        )
        .map(count_usize)
    }

    /// One bounded window of hit artists on an already-held connection. A
    /// Listing Page calls this instead of `LibraryQueryStore::hit_artists`.
    fn hit_artists_window_on(
        conn: &Connection,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> rusqlite::Result<Vec<Artist>> {
        let needle = query.to_lowercase();
        // Window of hit artists (name match or any album hit) LEFT JOINed
        // to their hit albums, so each artist's hit-album keys arrive in
        // canonical browsing order and a name-hit artist whose albums are
        // not themselves hits still appears with an empty key list.
        let mut stmt = conn.prepare_cached(&format!(
            "WITH window AS (
                SELECT ar.name
                FROM artists ar
                WHERE {ARTIST_HIT_SQL}
                ORDER BY ar.name ASC
                LIMIT ?2 OFFSET ?3
             )
             SELECT w.name, a.title
             FROM window w
             LEFT JOIN albums a
               ON a.album_artist = w.name
              AND {ALBUM_HIT_SQL}
             ORDER BY w.name ASC, COALESCE(a.year, 0) DESC, a.title ASC",
        ))?;
        let rows = stmt.query_map(
            rusqlite::params![
                needle,
                i64::try_from(limit).unwrap_or(i64::MAX),
                i64::try_from(offset).unwrap_or(i64::MAX),
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
        )?;
        // The window is ordered by artist and the LEFT JOIN keeps one row
        // per hit album, so consecutive rows group naturally.
        let mut artists: Vec<Artist> = Vec::new();
        for row in rows {
            let (name, hit_title) = row?;
            push_artist_row(&mut artists, name, hit_title);
        }
        Ok(artists)
    }

    /// Total artists for [`Self::artists_window_on`] semantics on an
    /// already-held connection. A Listing Page calls this instead of
    /// `LibraryQueryStore::artists_count`, which would take the
    /// non-reentrant connection lock a second time.
    fn artists_count_on(conn: &Connection) -> rusqlite::Result<usize> {
        conn.query_row("SELECT COUNT(*) FROM artists", [], |row| {
            row.get::<_, i64>(0)
        })
        .map(count_usize)
    }

    /// One bounded artist window on an already-held connection. A Listing
    /// Page calls this instead of `LibraryQueryStore::artists_window`.
    fn artists_window_on(
        conn: &Connection,
        direction: SortDirection,
        offset: usize,
        limit: usize,
    ) -> rusqlite::Result<Vec<Artist>> {
        let name_order = match direction {
            SortDirection::Ascending => "ASC",
            SortDirection::Descending => "DESC",
        };
        let mut stmt = conn.prepare_cached(&format!(
            "WITH window AS (
                SELECT name FROM artists
                ORDER BY name {name_order}
                LIMIT ?1 OFFSET ?2
             )
             SELECT w.name, a.title
             FROM window w
             LEFT JOIN albums a ON a.album_artist = w.name
             ORDER BY w.name {name_order}, COALESCE(a.year, 0) DESC, a.title ASC"
        ))?;
        let rows = stmt.query_map(
            rusqlite::params![
                i64::try_from(limit).unwrap_or(i64::MAX),
                i64::try_from(offset).unwrap_or(i64::MAX),
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
        )?;
        // The window is ordered by artist and the LEFT JOIN keeps one row
        // per album, so consecutive rows group naturally into artists
        // carrying their canonical album keys.
        let mut artists: Vec<Artist> = Vec::new();
        for row in rows {
            let (name, title) = row?;
            push_artist_row(&mut artists, name, title);
        }
        Ok(artists)
    }

    /// Total albums for [`Self::albums_window_on`] semantics on an
    /// already-held connection. A Listing Page calls this instead of
    /// `LibraryQueryStore::albums_count`, which would take the
    /// non-reentrant connection lock a second time.
    fn albums_count_on(conn: &Connection) -> rusqlite::Result<usize> {
        conn.query_row("SELECT COUNT(*) FROM albums", [], |row| {
            row.get::<_, i64>(0)
        })
        .map(count_usize)
    }

    /// One bounded album window on an already-held connection. A Listing
    /// Page calls this instead of `LibraryQueryStore::albums_window`.
    fn albums_window_on(
        conn: &Connection,
        direction: SortDirection,
        offset: usize,
        limit: usize,
    ) -> rusqlite::Result<Vec<Album>> {
        let (artist_order, year_order, title_order) = match direction {
            SortDirection::Ascending => ("ASC", "DESC", "ASC"),
            SortDirection::Descending => ("DESC", "ASC", "DESC"),
        };
        let mut stmt = conn.prepare_cached(&format!(
            "WITH window AS (
                SELECT album_artist, title, year, genre
                FROM albums
                ORDER BY album_artist {artist_order}, COALESCE(year, 0) {year_order}, title {title_order}
                LIMIT ?1 OFFSET ?2
             )
             SELECT w.album_artist, w.title, w.year, w.genre,
                    t.album_title_key, t.path
             FROM window w
             LEFT JOIN tracks t
               ON t.album_artist_key = w.album_artist
              AND t.album_title_key = w.title
             ORDER BY w.album_artist {artist_order}, COALESCE(w.year, 0) {year_order}, w.title {title_order},
                      COALESCE(t.track_number, 0) ASC, t.path ASC"
        ))?;
        let rows = stmt.query_map(
            rusqlite::params![
                i64::try_from(limit).unwrap_or(i64::MAX),
                i64::try_from(offset).unwrap_or(i64::MAX),
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            },
        )?;
        // The window is ordered canonically and the LEFT JOIN keeps one
        // row per track, so consecutive rows group naturally per album.
        let mut albums: Vec<Album> = Vec::new();
        for row in rows {
            let (artist, title, year, genre, path) = row?;
            push_album_row(&mut albums, artist, title, year, genre, path);
        }
        Ok(albums)
    }

    /// Total genre entries for [`Self::genres_window_on`] semantics on an
    /// already-held connection. A Listing Page calls this instead of
    /// `LibraryQueryStore::genres_count`, which would take the
    /// non-reentrant connection lock a second time.
    fn genres_count_on(conn: &Connection) -> rusqlite::Result<usize> {
        let mut stmt = conn.prepare(&format!(
            "SELECT genre FROM tracks
             WHERE {HAS_GENRE_SQL}"
        ))?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut genres = std::collections::HashSet::new();
        for row in rows {
            for segment in genre_segments(&row?) {
                genres.insert(segment.to_string());
            }
        }
        Ok(genres.len())
    }

    /// One bounded genre window on an already-held connection. A Listing
    /// Page calls this instead of `LibraryQueryStore::genres_window`.
    fn genres_window_on(
        conn: &Connection,
        direction: SortDirection,
        offset: usize,
        limit: usize,
    ) -> rusqlite::Result<Vec<GenreCount>> {
        // The entries split in Rust (exactly like `genre_counts`); the
        // window slices the sorted entries afterwards, so the direction
        // reversal is a Rust reorder of the pre-window entries.
        let mut stmt = conn.prepare(&format!(
            "SELECT genre FROM tracks
             WHERE {HAS_GENRE_SQL}"
        ))?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut entries = sorted_genre_counts(rows)?;
        match direction {
            SortDirection::Ascending => {}
            SortDirection::Descending => entries.reverse(),
        }
        Ok(entries.into_iter().skip(offset).take(limit).collect())
    }

    /// Total artists within `genre` for [`Self::artists_in_genre_window_on`]
    /// semantics on an already-held connection. A Listing Page calls this
    /// instead of `LibraryQueryStore::artists_in_genre_count`, which would
    /// take the non-reentrant connection lock a second time.
    fn artists_in_genre_count_on(conn: &Connection, genre: &str) -> rusqlite::Result<usize> {
        let mut stmt = conn.prepare(&format!(
            "SELECT DISTINCT album_artist_key, genre FROM tracks
             WHERE {HAS_GENRE_SQL}"
        ))?;
        let pairs = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut artists: Vec<String> = Vec::new();
        for (artist, stored) in pairs {
            if genre_contains(&stored, genre) && !artists.contains(&artist) {
                artists.push(artist);
            }
        }
        Ok(artists.len())
    }

    /// One bounded window of genre artists on an already-held connection. A
    /// Listing Page calls this instead of
    /// `LibraryQueryStore::artists_in_genre_window`.
    fn artists_in_genre_window_on(
        conn: &Connection,
        genre: &str,
        direction: SortDirection,
        offset: usize,
        limit: usize,
    ) -> rusqlite::Result<Vec<Artist>> {
        // The genre-scoped (artist, album) membership splits in Rust like
        // `artists_in_genre`; the window slices the name-ascending artists
        // afterwards, so the direction reversal is a Rust reorder.
        let mut stmt = conn.prepare(&format!(
            "SELECT album_artist_key, album_title_key, genre
             FROM tracks
             WHERE {HAS_GENRE_SQL}"
        ))?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        let mut keys_by_artist: HashMap<String, Vec<String>> = HashMap::new();
        for row in rows {
            let (artist, title, stored_genre) = row?;
            if genre_contains(&stored_genre, genre) {
                keys_by_artist
                    .entry(artist.clone())
                    .or_default()
                    .push(format!("{artist} - {title}"));
            }
        }
        let mut names: Vec<String> = keys_by_artist.keys().cloned().collect();
        names.sort();
        match direction {
            SortDirection::Ascending => {}
            SortDirection::Descending => names.reverse(),
        }
        Ok(names
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|name| Artist {
                albums: keys_by_artist.remove(&name).unwrap_or_default(),
                name,
            })
            .collect())
    }

    /// Total albums within `artist` and `genre` for
    /// [`Self::artist_albums_in_genre_window_on`] semantics on an
    /// already-held connection. A Listing Page calls this instead of
    /// `LibraryQueryStore::artist_albums_in_genre_count`, which would take
    /// the non-reentrant connection lock a second time.
    fn artist_albums_in_genre_count_on(
        conn: &Connection,
        artist: &str,
        genre: &str,
    ) -> rusqlite::Result<usize> {
        let mut stmt = conn.prepare(&format!(
            "SELECT album_title_key, genre FROM tracks
             WHERE album_artist_key = ?1 AND {HAS_GENRE_SQL}
             ORDER BY {ALBUM_TRACK_ORDER_SQL}"
        ))?;
        let members = stmt.query_map(rusqlite::params![artist], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut titles: Vec<String> = Vec::new();
        for member in members {
            let (title, stored_genre) = member?;
            if genre_contains(&stored_genre, genre) && !titles.contains(&title) {
                titles.push(title);
            }
        }
        Ok(titles.len())
    }

    /// One bounded window of genre albums on an already-held connection. A
    /// Listing Page calls this instead of
    /// `LibraryQueryStore::artist_albums_in_genre_window`.
    fn artist_albums_in_genre_window_on(
        conn: &Connection,
        artist: &str,
        genre: &str,
        direction: SortDirection,
        offset: usize,
        limit: usize,
    ) -> rusqlite::Result<Vec<Album>> {
        let (year_order, title_order) = match direction {
            SortDirection::Ascending => ("DESC", "ASC"),
            SortDirection::Descending => ("ASC", "DESC"),
        };
        let mut stmt = conn.prepare_cached(&format!(
            "WITH window AS (
                SELECT title, year, genre FROM albums
                WHERE album_artist = ?1
                ORDER BY COALESCE(year, 0) {year_order}, title {title_order}
                LIMIT ?2 OFFSET ?3
             )
             SELECT w.title, w.year, w.genre, t.album_title_key, t.path, t.genre
             FROM window w
             LEFT JOIN tracks t
               ON t.album_artist_key = ?1
              AND t.album_title_key = w.title
             ORDER BY COALESCE(w.year, 0) {year_order}, w.title {title_order},
                      COALESCE(t.track_number, 0) ASC, t.path ASC"
        ))?;
        let rows = stmt.query_map(
            rusqlite::params![
                artist,
                i64::try_from(limit).unwrap_or(i64::MAX),
                i64::try_from(offset).unwrap_or(i64::MAX),
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            },
        )?;
        // The window is ordered canonically and the LEFT JOIN keeps one
        // row per track, so consecutive rows group naturally per album.
        // Only tracks whose own genre carries `genre` join an album's
        // membership — a Metal track never lands in the Rock list.
        let mut albums: Vec<Album> = Vec::new();
        for row in rows {
            let (title, year, album_genre, path, stored_genre) = row?;
            if albums.last().is_some_and(|a: &Album| a.title == title) {
                if let (Some(path), Some(stored_genre)) = (path, stored_genre)
                    && genre_contains(&stored_genre, genre)
                {
                    albums
                        .last_mut()
                        .expect("just checked")
                        .tracks
                        .push(TrackId(path));
                }
            } else {
                albums.push(Album {
                    artist: artist.to_string(),
                    title,
                    year: narrow_u32(year),
                    genre: album_genre,
                    tracks: path
                        .zip(stored_genre)
                        .filter(|(_, stored)| genre_contains(stored, genre))
                        .map(|(p, _)| vec![TrackId(p)])
                        .unwrap_or_default(),
                });
            }
        }
        // Drop albums holding no matching track (the genre filter): the
        // LEFT JOIN kept them for ordering, but without a genre-bearing
        // member they have no row in the scoped list.
        albums.retain(|album| !album.tracks.is_empty());
        Ok(albums)
    }
}

/// The tables whose `name` column identifies a row to the listener — every
/// kind of sidebar row the store holds. [`SqliteStore::reject_taken_sidebar_name`]
/// reads each of them, so a sidebar-wide rule has one list to grow rather than
/// one call site per table; the names are table literals, never caller input,
/// because an SQL identifier cannot be bound as a parameter.
const SIDEBAR_NAME_TABLES: &[&str] = &["playlists", "smart_playlists"];

/// Raise a store refusal from inside a transaction body.
///
/// [`SqliteStore::mutate`]'s body channel is a `rusqlite::Result`, and every
/// failure on that channel reaches its caller through [`op_error`], which
/// keeps the message of a `SqliteFailure` that carries one — verbatim, with
/// nothing but the operation's own context in front of it. So a refusal
/// written here surfaces as the store's single
/// [`StoreError::InvalidOperation`] variant, exactly like any other store
/// fault: no new variant, no panic.
///
/// The code rides along as a constraint violation because that is precisely
/// the constraint the database cannot express across two tables — the check
/// itself is this crate's Rust, never a SQL failure.
pub(crate) fn store_refusal(reason: String) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CONSTRAINT),
        Some(reason),
    )
}

impl SqliteStore {
    /// Refuse `name` when some other sidebar row already answers to it.
    ///
    /// A name is how the listener finds a row, and a Playlist name and a
    /// Custom Smart Playlist name identify the same kind of thing — one
    /// clickable row — so a name may be held by at most one row ACROSS the
    /// sidebar's tables. One table constraint cannot say that
    /// (`smart_playlists.name UNIQUE` sees one table and one spelling and is
    /// only a same-case backstop), so the rule lives here, in the store's
    /// mutation path, where it holds however the data arrived: every write
    /// that names a sidebar row calls this inside its own transaction, before
    /// it writes.
    ///
    /// The comparison trims first — the same trim the create and rename paths
    /// already apply to the stored value — and folds case with Rust's full
    /// Unicode [`str::to_lowercase`]. That is a deliberate asymmetry, not an
    /// oversight a later reader should unify: a name is identity, so it folds
    /// the way Rust folds, while a Rule's tag needle is content and folds
    /// through SQLite's ASCII-only `lower()` (ADR 0020). `Night Drive` and
    /// `night drive` can therefore never coexist **while** `РОК` and `рок`
    /// remain two genres. The SQL here only fetches candidates; folding never
    /// happens in the database.
    ///
    /// `resaved_row_id` is the id of the row being written when it already
    /// has one — a rename, or a Custom Smart Playlist re-save that keeps its
    /// id. That row is exempt, so a same-name re-save of itself is never
    /// refused; pass [`None`] for a create, where nothing is exempt. Ids are
    /// generated per table and never shared between them, so exempting an id
    /// cannot hide a clash between two different rows.
    ///
    /// The six Built-in Smart Playlist display names are NOT checked here:
    /// they exist only as code, never as rows in either table, so refusing a
    /// name that shadows one is an application-layer rule.
    ///
    /// # Errors
    /// [`store_refusal`] carrying the reason, naming `name`, when another row
    /// holds it — the store's single `StoreError::InvalidOperation` variant
    /// once [`SqliteStore::mutate`] wraps it. Propagates any query failure.
    pub(crate) fn reject_taken_sidebar_name(
        conn: &Connection,
        name: &str,
        resaved_row_id: Option<&str>,
    ) -> rusqlite::Result<()> {
        // Trimmed, then folded — and folded against each stored name the same
        // way, so a row seeded untrimmed by any path still compares by its
        // trimmed, folded identity.
        let given = name.trim();
        let wanted = given.to_lowercase();
        for table in SIDEBAR_NAME_TABLES {
            // The table name is a literal from the list above, never caller
            // text; an id, by contrast, is bound. `IS NOT` is the NULL-safe
            // comparison, so `None` (a create) exempts no row — and a row with
            // no id at all is invisible here exactly as it is to every other
            // read of these tables, because no write path can create one.
            let mut stmt =
                conn.prepare_cached(&format!("SELECT name FROM {table} WHERE id IS NOT ?1"))?;
            let rows = stmt.query_map([resaved_row_id], |row| row.get::<_, String>(0))?;
            for stored in rows {
                if stored?.trim().to_lowercase() == wanted {
                    return Err(store_refusal(format!(
                        "a Playlist or Custom Smart Playlist named {given:?} already exists"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Create-playlist body shared with the transaction wrapper above.
    /// Id generation dedupes against existing ids exactly like the former
    /// JSON-era logic, so two distinct names that slug alike in the same
    /// millisecond still cannot collide. Names themselves are no longer
    /// free to repeat: [`SqliteStore::reject_taken_sidebar_name`] runs first,
    /// across every sidebar table, folded case-insensitively.
    fn create_playlist_in_tx(
        conn: &Connection,
        name: &str,
        initial_tracks: &[TrackId],
    ) -> rusqlite::Result<PlaylistId> {
        Self::reject_taken_sidebar_name(conn, name, None)?;

        let mut id = PlaylistId::new(name);
        let mut suffix = 2;
        loop {
            let taken: i64 = conn.query_row(
                "SELECT COUNT(*) FROM playlists WHERE id = ?1",
                [&id.0],
                |row| row.get(0),
            )?;
            if taken == 0 {
                break;
            }
            id = PlaylistId(format!("{}-{suffix}", id.0));
            suffix += 1;
        }

        conn.execute(
            "INSERT INTO playlists(id, name, created_at) VALUES (?1, ?2, ?3)",
            rusqlite::params![id.0, name.trim(), nanos_from_system_time(SystemTime::now()),],
        )?;

        // Initial entries: exact duplicates dropped, order preserved.
        let mut seen = std::collections::HashSet::new();
        let mut position: i64 = 0;
        for track in initial_tracks {
            if seen.insert(track.clone()) {
                conn.execute(
                    "INSERT INTO playlist_entries(playlist_id, position, track_id)
                     VALUES (?1, ?2, ?3)",
                    rusqlite::params![id.0, position, track.0],
                )?;
                position += 1;
            }
        }
        Ok(id)
    }
}

impl SettingsStore for SqliteStore {
    /// Load every persisted setting from the typed tables. Missing values
    /// yield their defaults (see the port docs).
    fn load_settings(&self) -> Result<Settings, StoreError> {
        let scalars = self
            .with_connection(|conn| {
                conn.query_row(
                    "SELECT volume, advanced_mode, appearance, replaygain_enabled,
                            shuffle, repeat_mode,
                            skip_hidden_files, scan_formats, read_embedded_artwork,
                            smart_lists_collapsed, close_quits_app,
                            replaygain_pass_track, replaygain_pass_album,
                            replaygain_mode, reduce_motion, system_notifications,
                            window_x, window_y, window_width, window_height, window_maximized
                     FROM app_settings WHERE id = 1",
                    [],
                    |row| {
                        let scan_formats: String = row.get(7)?;
                        Ok(ScalarSettings {
                            volume: row.get(0)?,
                            advanced_mode: row.get::<_, i64>(1)? != 0,
                            appearance: row.get(2)?,
                            replaygain_enabled: row.get::<_, i64>(3)? != 0,
                            shuffle: row.get::<_, i64>(4)? != 0,
                            repeat_mode: row.get(5)?,
                            skip_hidden_files: row.get::<_, i64>(6)? != 0,
                            scan_formats: scan_formats
                                .split(',')
                                .filter(|extension| !extension.is_empty())
                                .map(str::to_string)
                                .collect(),
                            read_embedded_artwork: row.get::<_, i64>(8)? != 0,
                            smart_lists_collapsed: row.get::<_, i64>(9)? != 0,
                            close_quits_app: row.get::<_, i64>(10)? != 0,
                            replaygain_pass_track: row.get::<_, i64>(11)? != 0,
                            replaygain_pass_album: row.get::<_, i64>(12)? != 0,
                            replaygain_mode: row.get(13)?,
                            reduce_motion: row.get::<_, i64>(14)? != 0,
                            system_notifications: row.get::<_, i64>(15)? != 0,
                            window_x: row.get(16)?,
                            window_y: row.get(17)?,
                            window_width: row.get(18)?,
                            window_height: row.get(19)?,
                            window_maximized: row.get::<_, i64>(20)? != 0,
                        })
                    },
                )
            })
            .map_err(|e| op_error("failed to load settings", e))?;

        let library_paths = self.with_connection(|conn| {
            let mut stmt = conn.prepare("SELECT path FROM library_paths")?;
            let rows = stmt.query_map([], |row| Ok(PathBuf::from(row.get::<_, String>(0)?)))?;
            rows.collect()
        })?;

        let watch_states = self.with_connection(|conn| {
            let mut stmt = conn.prepare("SELECT path, state, warning_message FROM watch_states")?;
            let mapped = stmt.query_map([], |row| {
                let path: String = row.get(0)?;
                let state_text: String = row.get(1)?;
                let warning_message: Option<String> = row.get(2)?;
                Ok((
                    PathBuf::from(path),
                    match state_text.as_str() {
                        "enabled" => WatchState::Enabled,
                        "warning" => WatchState::Warning(warning_message.unwrap_or_else(|| {
                            String::from("watching is unavailable for this path")
                        })),
                        _ => WatchState::Disabled,
                    },
                ))
            })?;
            mapped.collect()
        })?;

        Ok(Settings {
            scalars,
            library_paths,
            watch_states,
        })
    }

    /// One small durable transaction for the scalar block.
    fn save_scalars(&mut self, scalars: &ScalarSettings) -> Result<(), StoreError> {
        self.mutate(
            SessionGeneration::None,
            |_| false,
            "failed to save settings",
            |conn| {
                conn.execute(
                    "UPDATE app_settings
                     SET volume = ?1, advanced_mode = ?2, appearance = ?3,
                         replaygain_enabled = ?4,
                         shuffle = ?5, repeat_mode = ?6,
                         skip_hidden_files = ?7, scan_formats = ?8,
                         read_embedded_artwork = ?9, smart_lists_collapsed = ?10,
                         close_quits_app = ?11, replaygain_pass_track = ?12,
                         replaygain_pass_album = ?13, replaygain_mode = ?14,
                         reduce_motion = ?15, system_notifications = ?16,
                         window_x = ?17, window_y = ?18,
                         window_width = ?19, window_height = ?20,
                         window_maximized = ?21
                     WHERE id = 1",
                    rusqlite::params![
                        scalars.volume,
                        i64::from(scalars.advanced_mode),
                        scalars.appearance,
                        i64::from(scalars.replaygain_enabled),
                        i64::from(scalars.shuffle),
                        scalars.repeat_mode,
                        i64::from(scalars.skip_hidden_files),
                        scalars.scan_formats.join(","),
                        i64::from(scalars.read_embedded_artwork),
                        i64::from(scalars.smart_lists_collapsed),
                        i64::from(scalars.close_quits_app),
                        i64::from(scalars.replaygain_pass_track),
                        i64::from(scalars.replaygain_pass_album),
                        scalars.replaygain_mode,
                        i64::from(scalars.reduce_motion),
                        i64::from(scalars.system_notifications),
                        scalars.window_x,
                        scalars.window_y,
                        scalars.window_width,
                        scalars.window_height,
                        i64::from(scalars.window_maximized),
                    ],
                )
                .map(|_| ())
            },
        )
    }

    /// Replace the library-path list in one small durable transaction.
    fn save_library_paths(&mut self, paths: &[std::path::PathBuf]) -> Result<(), StoreError> {
        self.mutate(
            SessionGeneration::None,
            |_| false,
            "failed to save library paths",
            |conn| {
                conn.execute("DELETE FROM library_paths", [])?;
                for p in paths {
                    conn.execute(
                        "INSERT INTO library_paths(path) VALUES (?1)",
                        [p.to_string_lossy().as_ref()],
                    )?;
                }
                Ok(())
            },
        )
    }

    /// Replace the whole watch-state map in one small durable transaction.
    fn save_watch_states(
        &mut self,
        states: &HashMap<PathBuf, WatchState>,
    ) -> Result<(), StoreError> {
        self.mutate(
            SessionGeneration::None,
            |_| false,
            "failed to save watch states",
            |conn| {
                conn.execute("DELETE FROM watch_states", [])?;
                for (path, state) in states {
                    let (state_text, warning_message) = match state {
                        WatchState::Disabled => ("disabled", None),
                        WatchState::Enabled => ("enabled", None),
                        WatchState::Warning(reason) => ("warning", Some(reason.clone())),
                    };
                    conn.execute(
                        "INSERT INTO watch_states(path, state, warning_message) VALUES (?1, ?2, ?3)",
                        rusqlite::params![
                            path.to_string_lossy(),
                            state_text,
                            warning_message
                        ],
                    )?;
                }
                Ok(())
            },
        )
    }
}
