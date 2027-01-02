//! The embedded migration ledger: the ordered schema history and its derived
//! checksums.
//!
//! Each migration's expected checksum is *derived from that migration's own
//! SQL text* (see [`Migration::checksum`]), so editing a shipped migration
//! changes what an already-migrated store is expected to have recorded instead
//! of diverging silently — and there is no literal anywhere to mistype.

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
/// [`SqliteStore::with_connection`](super::sqlite::SqliteStore::with_connection)
/// exposes the connection for tests.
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
    Migration {
        version: 24,
        name: "024_read_path_indexes",
        // Indexes for the reads that still scan the full tracks table
        // without one: the artist listing's sort and the album membership
        // join. The genre listing instead maintains a narrow aggregate
        // table, because a genre index costs a B-tree write for every
        // scanned track while the aggregate is updated once per committed
        // batch. The flat and title sorts, the play/favorite counts, and
        // substring search all measured about as fast on a full scan as on
        // any practical index, so they add write cost without read gain.
        sql: "CREATE INDEX idx_tracks_artist_order
          ON tracks(artist COLLATE NOCASE ASC, path ASC);
        CREATE INDEX idx_tracks_album_key
          ON tracks(album_artist_key, album_title_key);
        CREATE TABLE track_genre_counts (
          genre TEXT PRIMARY KEY,
          tracks INTEGER NOT NULL
        );
        INSERT INTO track_genre_counts(genre, tracks)
          SELECT genre, COUNT(*) FROM tracks
          WHERE genre IS NOT NULL AND genre != ''
          GROUP BY genre;",
    },
    Migration {
        version: 25,
        name: "025_fingerprint_schema",
        // Acoustic duplicate detection's two derived tables. Fingerprints
        // stay off `tracks` so every Track read keeps its narrow shape; the
        // compressed BLOB lives beside the source stamp and typed status that
        // drive Pass selection. Both edges reference `track_fingerprints`, so
        // deleting or re-fingerprinting a row cascades every edge scored
        // against the old fingerprint; deleting a Track cascades its
        // fingerprint and, through it, its edges. The incremental
        // auto-vacuum conversion is deliberately NOT here: `VACUUM` cannot
        // run inside the migration runner's transaction, so it is a
        // store-open maintenance step in `sqlite.rs`.
        sql: "CREATE TABLE track_fingerprints (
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
        );",
    },
    Migration {
        version: 26,
        name: "026_tool_tab_layout",
        // The tool-tab layout: the left rail's order and active tab as opaque
        // strings the frontend owns, the left pane's open flag (default open)
        // and Properties' open flag (default folded). Same add-a-column
        // precedent as migrations 019/021/022; both booleans carry the
        // 0/1 CHECK constraint, and the existing scalar row keeps every
        // earlier value untouched.
        sql: "ALTER TABLE app_settings
          ADD COLUMN left_tool_order TEXT NOT NULL DEFAULT 'library,smart_lists,playlists,duplicates,settings';
        ALTER TABLE app_settings
          ADD COLUMN left_tool_active TEXT NOT NULL DEFAULT 'library';
        ALTER TABLE app_settings
          ADD COLUMN left_tool_open INTEGER NOT NULL DEFAULT 1 CHECK (left_tool_open IN (0, 1));
        ALTER TABLE app_settings
          ADD COLUMN properties_open INTEGER NOT NULL DEFAULT 0 CHECK (properties_open IN (0, 1));",
    },
    Migration {
        version: 27,
        name: "027_track_fidelity",
        // A Track's Fidelity Passport: one derived row per Track, keyed by
        // its path and cascading with the Track (including Clear Library).
        // Failed rows store NULL in every fact column beside their reason;
        // Ready/Silent rows fill the fact columns. The active right-tool tab
        // is an opaque frontend-owned string like `left_tool_active`; it
        // defaults to Properties and shares the existing `properties_open`
        // scalar as its pane-open flag, so no second open column is added.
        sql: "CREATE TABLE track_fidelity (
          path TEXT PRIMARY KEY REFERENCES tracks(path) ON DELETE CASCADE,
          analysis_version INTEGER NOT NULL,
          source_len INTEGER NOT NULL,
          source_mtime_nanos INTEGER NOT NULL,
          status TEXT NOT NULL CHECK (status IN ('ready', 'silent', 'failed')),
          error TEXT,
          codec TEXT,
          codec_lossless INTEGER CHECK (codec_lossless IN (0, 1)),
          sample_rate INTEGER,
          channels INTEGER,
          bit_depth INTEGER,
          bitrate_bps INTEGER,
          loudness_lufs REAL,
          true_peak_dbtp REAL,
          sample_peak_dbfs REAL,
          loudness_range_lu REAL,
          plr_lu REAL,
          clipped_samples INTEGER,
          clipped_runs INTEGER,
          bandwidth_hz REAL,
          edge_db_per_octave REAL,
          dead_zone_share REAL,
          effective_bit_depth INTEGER,
          expected_frames INTEGER,
          decoded_frames INTEGER,
          integrity TEXT CHECK (integrity IN ('verified', 'mismatch', 'no_checksum', 'not_applicable')),
          computed_at_nanos INTEGER NOT NULL
        );
        ALTER TABLE app_settings
          ADD COLUMN right_tool_active TEXT NOT NULL DEFAULT 'properties';",
    },
    Migration {
        version: 28,
        name: "028_fidelity_pass_after_scan",
        // The persisted Fidelity Pass after-scan preference: the same
        // add-a-column precedent as migrations 018/019/021/022/026/027, so
        // an existing scalar row keeps every earlier value and a fresh store
        // arrives at the default (off). A future settings-table rebuild must
        // carry this column in its snapshot and INSERT lists like the rest.
        sql: "ALTER TABLE app_settings
          ADD COLUMN fidelity_pass_after_scan INTEGER NOT NULL DEFAULT 0 CHECK (fidelity_pass_after_scan IN (0, 1));",
    },
    Migration {
        version: 29,
        name: "029_track_fidelity_finding_mask",
        // The finding mask every Passport carries beside its facts: the OR
        // of the finding-kind bits the Fidelity Pass computed at write time,
        // 0 when nothing fired. The same add-a-column precedent as
        // migrations 018/019/021/022/026/027/028; existing rows default to
        // 0 and become stale at the analysis-version bump, so the next
        // library-wide pass rewrites them with their mask — there is no
        // mask backfill that skips the analyzer.
        sql: "ALTER TABLE track_fidelity ADD COLUMN finding_mask INTEGER NOT NULL DEFAULT 0;",
    },
    Migration {
        version: 30,
        name: "030_library_path_records_and_path_key",
        // The durable Library Path record beside the legacy path list, and
        // the derived comparison key beside every stored Track path.
        //
        // `library_path_records` carries the stable local id, label, raw
        // last-mount path, path inside the volume, volume kind and identity
        // source, the observed path identity policy bits (0 = exact bytes),
        // last-seen nanos, forgotten flag, and registration position.
        // Existing path-only rows backfill as Local / LocalPath records in
        // insertion order with the path as label; the adapter's store-open
        // step then stamps the platform default policy onto those backfilled
        // Local rows (migration SQL is checksummed and platform-neutral, so
        // it records a pending marker instead) and rebuilds `path_key` below.
        //
        // `tracks.path_key` is a derived, indexed comparison key: NOT part of
        // the Track read columns, never authoritative display text. It starts
        // empty for pre-existing rows because SQLite cannot run the Rust
        // path-key normalization here; the store-open step sees the empty
        // rows and runs `rebuild_track_path_keys`. Writes through the scan
        // batch compute the key in Rust and bind it. Every folder read,
        // subtree read, fingerprint clear, and `remove_library_path` selects
        // rows through `idx_tracks_path_key` with the component-boundary
        // range predicate; `remove_library_path` also removes the root's
        // record and its legacy `library_paths` row.
        sql: "CREATE TABLE library_path_records (
          id TEXT PRIMARY KEY,
          label TEXT NOT NULL,
          last_mount_path TEXT NOT NULL UNIQUE,
          path_in_volume TEXT NOT NULL,
          kind TEXT NOT NULL CHECK (kind IN ('local', 'removable', 'network')),
          identity_source TEXT NOT NULL CHECK (identity_source IN ('marker', 'volume_id', 'label', 'network', 'local_path')),
          identity_value TEXT,
          policy_bits INTEGER NOT NULL DEFAULT 0,
          last_seen_nanos INTEGER,
          forgotten INTEGER NOT NULL DEFAULT 0 CHECK (forgotten IN (0, 1)),
          position INTEGER NOT NULL
        );
        INSERT INTO library_path_records (
          id, label, last_mount_path, path_in_volume, kind, identity_source,
          identity_value, policy_bits, last_seen_nanos, forgotten, position
        )
          SELECT
            'lp-' || rowid, path, path, '', 'local', 'local_path',
            NULL, 0, NULL, 0, rowid
          FROM library_paths;
        ALTER TABLE tracks ADD COLUMN path_key TEXT NOT NULL DEFAULT '';
        CREATE INDEX idx_tracks_path_key ON tracks(path_key);
        INSERT INTO store_metadata(key, value)
          VALUES ('library_path_policy_backfill_pending', '1');",
    },
    Migration {
        version: 31,
        name: "031_library_path_identity_flags",
        // The opt-in collection-marker flag (default off: no hidden file is
        // ever written to a volume unless the listener enables the marker)
        // and the explicit-confirmation flag a label-only removable identity
        // earns once the user confirms its candidate. Both default 0 and are
        // CHECK-constrained to the boolean vocabulary.
        sql: "ALTER TABLE library_path_records
          ADD COLUMN marker_opt_in INTEGER NOT NULL DEFAULT 0 CHECK (marker_opt_in IN (0, 1));
        ALTER TABLE library_path_records
          ADD COLUMN label_confirmed INTEGER NOT NULL DEFAULT 0 CHECK (label_confirmed IN (0, 1));",
    },
    Migration {
        version: 32,
        name: "032_load_profile",
        // The Background load profile: how much of the machine background
        // scans and analysis may use. The same add-a-column precedent as
        // migrations 018/019/021/022/026/027/028, so an existing scalar row
        // keeps every earlier value and a fresh or upgraded store arrives
        // at the default (Balanced, code 1). The column's CHECK accepts
        // only the four profile codes; the domain maps an unknown stored
        // value back to Balanced on read. A future settings-table rebuild
        // must carry this column in its snapshot and INSERT lists like the
        // rest.
        sql: "ALTER TABLE app_settings
          ADD COLUMN load_profile INTEGER NOT NULL DEFAULT 1 CHECK (load_profile IN (0, 1, 2, 3));",
    },
    Migration {
        version: 33,
        name: "033_duplicate_ignores",
        // The user's "not a duplicate" decisions: one row per Track pair the
        // duplicate projection must treat as unverified. Both endpoints
        // cascade with their Track row, so removing a Track or clearing the
        // Library can never leave an ignore behind. The pair is stored in
        // path order so the same pair has one row, and the primary key is
        // also the lookup index. The mutation bumps the Library generation,
        // which rebuilds the duplicate projection's core snapshot.
        sql: "CREATE TABLE duplicate_ignores (
          track_a TEXT NOT NULL REFERENCES tracks(path) ON DELETE CASCADE,
          track_b TEXT NOT NULL REFERENCES tracks(path) ON DELETE CASCADE,
          ignored_at_nanos INTEGER NOT NULL,
          PRIMARY KEY (track_a, track_b),
          CHECK (track_a < track_b)
        );",
    },
    Migration {
        version: 34,
        name: "034_language",
        // The chosen interface language as a BCP-47 tag; empty follows the
        // system. The frontend validates it against the compiled
        // dictionaries, so the column carries no CHECK constraint and an
        // unknown or removed tag simply reads as following the system.
        sql: "ALTER TABLE app_settings
              ADD COLUMN language TEXT NOT NULL DEFAULT '';",
    },
    Migration {
        version: 35,
        name: "035_track_tag_edits",
        // The imported base tags and the user's per-field overrides stay
        // separate from the effective `tracks` row so a rescan can refresh
        // the base without discarding an edit. Three states per field: no
        // row inherits the base, a value overrides it, and a row with both
        // value columns NULL is an explicit clear that survives rescans.
        // Existing rows backfill their effective values as the base, and
        // `METADATA_VERSION` stays 2 because the stored metadata shape did
        // not move.
        sql: "CREATE TABLE track_source_tags (
          path TEXT PRIMARY KEY REFERENCES tracks(path) ON DELETE CASCADE,
          title TEXT, artist TEXT, album TEXT, album_artist TEXT,
          track_number INTEGER, disc_number INTEGER, genre TEXT, year INTEGER,
          composer TEXT, comment TEXT
        );
        INSERT INTO track_source_tags(path, title, artist, album, album_artist, track_number,
          disc_number, genre, year, composer, comment)
          SELECT path, title, artist, album, album_artist, track_number, disc_number,
                 genre, year, composer, comment FROM tracks;

        CREATE TABLE track_tag_edits (
          path TEXT NOT NULL REFERENCES tracks(path) ON DELETE CASCADE,
          field TEXT NOT NULL CHECK (field IN ('title','artist','album','album_artist','track_number','disc_number','genre','year','composer','comment')),
          text_value TEXT,
          number_value INTEGER,
          PRIMARY KEY (path, field),
          CHECK (text_value IS NULL OR number_value IS NULL),
          CHECK (number_value IS NULL OR number_value >= 0),
          CHECK (
            (field IN ('title','artist','album','album_artist','genre','composer','comment') AND number_value IS NULL)
            OR (field IN ('track_number','disc_number','year') AND text_value IS NULL)
          )
        );",
    },
    Migration {
        version: 36,
        name: "036_verbatim_path_normalization_pending",
        // Windows `std::fs::canonicalize` hands back verbatim spellings
        // (`\\?\C:\Music\...`, `\\?\UNC\server\share\...`), and older builds
        // stored them as-is: Track identity is its path, so the prefix
        // propagated into every path-keyed row and into the derived
        // `tracks.path_key` (`/?/c:/music`). Plain spelling is now the
        // storage convention, so an upgrading store needs a one-time pass
        // that rewrites the convertible spellings. Migration SQL cannot run
        // the form-aware peel (it is pure Rust string work and deliberately
        // refuses `\\?\Volume{GUID}\...` and long paths), so this only
        // records a pending marker for the store-open pass; the marker is
        // inserted ONLY when at least one path-keyed row actually begins
        // with `\\?\`, which keeps fresh stores — and stores that never
        // stored a verbatim path — from paying for the pass.
        sql: "INSERT INTO store_metadata(key, value)
          SELECT 'verbatim_path_normalization_pending', '1'
          WHERE EXISTS(SELECT 1 FROM tracks WHERE path LIKE '\\\\?\\%')
             OR EXISTS(SELECT 1 FROM library_path_records WHERE last_mount_path LIKE '\\\\?\\%')
             OR EXISTS(SELECT 1 FROM watch_states WHERE path LIKE '\\\\?\\%')
             OR EXISTS(SELECT 1 FROM library_paths WHERE path LIKE '\\\\?\\%')
             OR EXISTS(SELECT 1 FROM playlist_entries WHERE track_id LIKE '\\\\?\\%')
             OR EXISTS(SELECT 1 FROM track_fingerprints WHERE path LIKE '\\\\?\\%')
             OR EXISTS(SELECT 1 FROM track_fidelity WHERE path LIKE '\\\\?\\%')
             OR EXISTS(SELECT 1 FROM track_source_tags WHERE path LIKE '\\\\?\\%')
             OR EXISTS(SELECT 1 FROM track_tag_edits WHERE path LIKE '\\\\?\\%')
             OR EXISTS(SELECT 1 FROM duplicate_edges
                        WHERE track_a LIKE '\\\\?\\%' OR track_b LIKE '\\\\?\\%')
             OR EXISTS(SELECT 1 FROM duplicate_ignores
                        WHERE track_a LIKE '\\\\?\\%' OR track_b LIKE '\\\\?\\%');",
    },
    Migration {
        version: 37,
        name: "037_track_fidelity_spectrum_facts",
        // The version-3 Fidelity Passport spectrum facts: the peak-relative
        // −65 dB cutoff, cutoff stability share and spread, spectral-hole
        // density, and the resampling fingerprint. Every column is nullable
        // with no default, so a Silent row or an older row keeps NULL rather
        // than a coerced zero. The fingerprint's CHECK accepts only its two
        // stable spellings.
        sql: "ALTER TABLE track_fidelity ADD COLUMN cutoff_hz REAL;
        ALTER TABLE track_fidelity ADD COLUMN cutoff_stability_share REAL;
        ALTER TABLE track_fidelity ADD COLUMN cutoff_spread_khz REAL;
        ALTER TABLE track_fidelity ADD COLUMN spectral_hole_density REAL;
        ALTER TABLE track_fidelity
          ADD COLUMN resample_fingerprint TEXT
            CHECK (resample_fingerprint IN ('half_sample_rate', 'quarter_sample_rate'));",
    },


    Migration {
        version: 38,
        name: "038_smart_rules_content_lossless_field",
        // The Content lossless Matchable Field. SQLite cannot alter a CHECK
        // constraint, so `smart_rules` is rebuilt with `field_id`'s list
        // widened by the new id — the same rebuild precedent as migrations
        // 010/012/023, whose table is the one a CHECK-constrained column
        // lives on.
        //
        // Every existing Rule row carries over byte-for-byte: the id, the box
        // it belongs to, the field and operator, the negation, the value
        // (including the `is_missing` NULL) and the sibling position. No
        // other column of `smart_rules` and no other table moves.
        //
        // No table has a foreign key pointing at `smart_rules`, so the drop
        // leaves nothing dangling; `smart_rules.box_id`'s own reference to
        // `smart_rule_boxes` is kept by the rebuilt table. `legacy_alter_table`
        // is on for the rename so SQLite renames the table and does not try
        // to rewrite any reference to it — there is none to rewrite, and
        // keeping the pragma local to this batch leaves the connection as it
        // was found.
        sql: "PRAGMA legacy_alter_table = ON;
        CREATE TABLE smart_rules_new (
          id          TEXT PRIMARY KEY,
          box_id      TEXT NOT NULL REFERENCES smart_rule_boxes(id) ON DELETE CASCADE,
          field_id    TEXT NOT NULL CHECK (field_id IN ('genre','artist','album_artist',
                        'album','title','composer','comment','year','duration','play_count',
                        'last_played','date_added','favorite','sample_rate','channels','lossless',
                        'content_lossless')),
          operator_id TEXT NOT NULL CHECK (operator_id IN ('is','contains','greater_than',
                        'less_than','equal_to','in_last','before','after','is_missing')),
          negated     INTEGER NOT NULL DEFAULT 0 CHECK (negated IN (0, 1)),
          value       TEXT,
          position    INTEGER NOT NULL
        );
        INSERT INTO smart_rules_new (
          id, box_id, field_id, operator_id, negated, value, position
        )
        SELECT
          id, box_id, field_id, operator_id, negated, value, position
        FROM smart_rules;
        DROP TABLE smart_rules;
        ALTER TABLE smart_rules_new RENAME TO smart_rules;
        PRAGMA legacy_alter_table = OFF;",
    },
    Migration {
        version: 39,
        name: "039_track_fidelity_deep_verification",
        // The deep lossless verification result: the typed outcome, the deep
        // version that produced it (the freshness gate beside the source
        // stamp), and when it was recorded. All three are nullable with no
        // default, so a row that was never deep-scanned (or a stale row) keeps
        // NULL rather than a coerced value. The outcome's CHECK accepts only
        // the stable stored spellings; choon's own verdict wording never
        // becomes riff's.
        sql: "ALTER TABLE track_fidelity ADD COLUMN deep_outcome TEXT
          CHECK (deep_outcome IN ('consistent', 'likely_transcode', 'mixed_sources',
            'possibly_lossy', 'inconclusive'));
        ALTER TABLE track_fidelity ADD COLUMN deep_version INTEGER;
        ALTER TABLE track_fidelity ADD COLUMN deep_scanned_at_nanos INTEGER;",
    },
    Migration {
        version: 40,
        name: "040_fidelity_deep_verify_scalar",
        // The persisted deep lossless verification toggle: whether a
        // library-wide Fidelity Pass continues into the deep phase after the
        // fast phase completes. Defaults off (0); the 0/1 CHECK is the same
        // boolean vocabulary as migration 028's scalar. An existing row keeps
        // every earlier value and an upgraded store arrives at the default.
        sql: "ALTER TABLE app_settings
          ADD COLUMN fidelity_deep_verify INTEGER NOT NULL DEFAULT 0
            CHECK (fidelity_deep_verify IN (0, 1));",
    },
];
