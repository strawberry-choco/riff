//! The `SQLite` `Application Store`.
//!
//! riff's single authoritative persistent state lives in one embedded `SQLite`
//! database. This module owns opening the database file, configuring the
//! connection for durability, and running the embedded, checksummed migration
//! set owned by [`migrations`](super::migrations).
//!
//! Open failures are split into two answers. An **integrity signal** (a store
//! whose recorded migration state is not this build's) refuses to open and
//! leaves the file exactly as it was; a genuinely **corrupt** store is renamed
//! aside and rebuilt fresh. Both surface as clear [`StoreError`]s rather than
//! silent fallbacks.
//!
//! # Derived path key and Library Path policy
//!
//! Every stored Track carries a derived `path_key` column beside its raw
//! `path`: the normalized comparison key produced by
//! [`riff_library::domain::path_identity::path_key`] under the Library Path
//! record whose policy covers that Track (or the platform default when no
//! record covers it). The key is an index, never authoritative display or
//! identity text — reads return the raw spelled `path`.
//!
//! - **Writes.** The scan-batch upsert computes the key in Rust from the
//!   Track's raw path and the policy resolved for it, and binds it beside the
//!   raw path.
//! - **Policy changes.** [`SettingsStore::save_library_path_records`]
//!   compares the previous records with the new ones. For every record whose
//!   path, policy, or forgotten flag changed (added, removed, re-policied,
//!   forgotten, or re-enabled), it selects the affected Tracks through the
//!   indexed key range under the policy that was in effect before the save,
//!   then recomputes their keys under the policy now in effect. The same
//!   transaction writes the records and keeps the legacy `library_paths`
//!   table in sync with the active (non-forgotten) records.
//! - **Upgrades and rebuilds.** Migration 030 leaves pre-existing Track keys
//!   empty because SQLite cannot run the Rust normalization; opening the
//!   store detects any empty key and runs the rebuild path. The explicit
//!   rebuild and bulk recompute methods expose the same path for tests and
//!   policy changes.
//! - **Reads.** Folder probes, direct listings, subtree listings, fingerprint
//!   clears, and `remove_library_path` all select through the indexed
//!   `path_key` component-boundary predicate
//!   ([`PATH_KEY_MEMBERSHIP_SQL`]), resolving the policy from the Library
//!   Path records with `policy_for_path`. Relocation selection for ticket 06
//!   uses [`SqliteStore::track_ids_under_root_policy`] (or the same
//!   `pub(crate)` membership helpers), never a full table scan.

use crossbeam_channel::Sender;
use riff_library::domain::path_identity::{key_is_within, key_prefix_range, path_key};
use riff_persistence::errors::StoreError;
use riff_persistence::field_catalog::ValueType;
use riff_persistence::fingerprint::{StoreMaintenance, VacuumBytes};
use riff_persistence::path_identity::PathIdentityPolicy;
use riff_persistence::playlist::{Playlist, PlaylistId};
use riff_persistence::store::{
    CustomSmartPlaylist, DEFAULT_LEFT_TOOL_ACTIVE, DEFAULT_LEFT_TOOL_ORDER,
    DEFAULT_RIGHT_TOOL_ACTIVE, FullScanSummary, LOST_GEMS_THRESHOLD, LibraryCounts,
    LibraryMutationStore, LibraryPathKind, LibraryPathRecord, LibraryQueryStore, ListingWindow,
    Page, PlaylistEntry, PlaylistStore, RuleTree, ScalarSettings, Settings, SettingsStore,
    SmartPlaylistTree, SortDirection, StoreChanged, StoreGeneration, StoreMigrations,
    TagEditCommit, TrackListOrder, VolumeIdentitySource, WatchState, library_path_id_for,
};
use riff_persistence::sync::MutexExt;
use riff_persistence::tag_edit::{ReplayGainTags, TagEdit, TagField, TagOverride, TagValue};
use riff_persistence::track::{
    Album, Artist, GenreCount, SmartPlaylistKind, Track, TrackId, TrackMetadata,
};
use rusqlite::{Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::field_columns::{is_genre_set, picker_column};
use super::migrations::embedded_migrations;
use super::rule_sql::{self, Predicate};
use crate::filesystem::volumes::platform_default_policy;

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

/// The comparison key for a raw path under `policy`. Internal helper so the
/// adapter (and ticket 06's relocation selection) computes keys through one
/// entry point.
pub(crate) fn path_key_for(raw: &str, policy: PathIdentityPolicy) -> String {
    path_key(raw, policy)
}

/// Indexed component-boundary membership over the derived `path_key` column.
///
/// `?1` is the root key itself (matches the root row), `?2`/`?3` are
/// [`key_prefix_range`]'s inclusive lower and exclusive upper bounds for the
/// root's descendants. The range alone excludes the root row a non-`/`
/// root key needs; the equality adds it back. Both branches are served by
/// `idx_tracks_path_key`.
pub(crate) const PATH_KEY_MEMBERSHIP_SQL: &str =
    "(path_key = ?1 OR (path_key >= ?2 AND path_key < ?3))";

/// One root's [`PATH_KEY_MEMBERSHIP_SQL`] predicate and its three bound
/// parameters, produced and consumed together so a caller cannot pair the SQL
/// with another root's parameters.
#[derive(Debug, Clone)]
pub(crate) struct RootMembership {
    params: [String; 3],
}

impl RootMembership {
    /// Bind the membership parameters for `root_raw` under an explicit
    /// `policy`.
    pub(crate) fn for_policy(root_raw: &str, policy: PathIdentityPolicy) -> Self {
        let root_key = path_key_for(root_raw, policy);
        let (lower, upper) = key_prefix_range(&root_key);
        Self {
            params: [root_key, lower, upper],
        }
    }

    /// Resolve the policy covering `root_text` from the store's Library Path
    /// records, then bind the membership parameters for it.
    pub(crate) fn from_store(conn: &Connection, root_text: &str) -> rusqlite::Result<Self> {
        let policy = policy_for_path(conn, root_text)?;
        Ok(Self::for_policy(root_text, policy))
    }

    /// The indexed membership predicate text.
    pub(crate) const SQL: &'static str = PATH_KEY_MEMBERSHIP_SQL;

    /// The root key (`?1`).
    pub(crate) fn root_key(&self) -> &str {
        &self.params[0]
    }

    /// The three bound parameters in `?1`, `?2`, `?3` order.
    pub(crate) fn params(&self) -> [&str; 3] {
        [&self.params[0], &self.params[1], &self.params[2]]
    }
}

/// Run one path-key rewrite pass: select every `(rowid, path, path_key)` row
/// `select_sql` returns (bound to `select_params`), resolve the policy covering
/// each raw path with `policy_for`, then write the recomputed key when it
/// differs from the stored one. Returns the number of rows whose key changed.
fn rewrite_path_keys_in_tx<P: rusqlite::Params>(
    conn: &Connection,
    select_sql: &str,
    select_params: P,
    policy_for: impl Fn(&str) -> PathIdentityPolicy,
) -> rusqlite::Result<usize> {
    let rows: Vec<(i64, String, String)> = {
        let mut stmt = conn.prepare_cached(select_sql)?;
        let mapped = stmt.query_map(select_params, |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        mapped.collect::<rusqlite::Result<_>>()?
    };
    let mut update = conn.prepare_cached("UPDATE tracks SET path_key = ?1 WHERE rowid = ?2")?;
    let mut updated = 0;
    for (rowid, path, current_key) in rows {
        let policy = policy_for(&path);
        let new_key = path_key_for(&path, policy);
        if new_key != current_key {
            update.execute(rusqlite::params![new_key, rowid])?;
            updated += 1;
        }
    }
    Ok(updated)
}

/// Turn a stored `policy_bits` integer into the two policy bits.
fn policy_bits_from_i64(bits: i64) -> u8 {
    u8::try_from(bits.clamp(0, i64::from(u8::MAX))).unwrap_or(0)
}

/// One active Library Path record projected to what policy resolution needs:
/// its key under its own policy, and that policy.
pub(crate) struct PolicyRecord {
    pub(crate) root_key: String,
    pub(crate) policy: PathIdentityPolicy,
}

/// Load the active (non-forgotten) Library Path policies in registration
/// order. Used by every path-key computation to resolve the policy covering
/// a raw path.
pub(crate) fn load_policy_records(conn: &Connection) -> rusqlite::Result<Vec<PolicyRecord>> {
    let mut stmt = conn.prepare_cached(
        "SELECT last_mount_path, policy_bits FROM library_path_records
         WHERE forgotten = 0
         ORDER BY position, rowid",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    let mut records = Vec::new();
    for row in rows {
        let (path, bits) = row?;
        let policy = PathIdentityPolicy::from_bits(policy_bits_from_i64(bits));
        let root_key = path_key_for(&path, policy);
        records.push(PolicyRecord { root_key, policy });
    }
    Ok(records)
}

/// The policy covering `raw`: the longest matching active record key wins;
/// paths outside every registered root use the platform default.
pub(crate) fn policy_from_records(records: &[PolicyRecord], raw: &str) -> PathIdentityPolicy {
    let mut best: Option<PathIdentityPolicy> = None;
    let mut best_len = 0usize;
    for record in records {
        let candidate = path_key_for(raw, record.policy);
        if key_is_within(&record.root_key, &candidate) && record.root_key.len() >= best_len {
            best_len = record.root_key.len();
            best = Some(record.policy);
        }
    }
    best.unwrap_or_else(platform_default_policy)
}

/// Resolve the path identity policy covering `raw` from the store's Library
/// Path records.
pub(crate) fn policy_for_path(
    conn: &Connection,
    raw: &str,
) -> rusqlite::Result<PathIdentityPolicy> {
    let records = load_policy_records(conn)?;
    Ok(policy_from_records(&records, raw))
}

/// The policy covering `raw` from an in-memory record set — the same longest
/// matching root rule as [`policy_for_path`], used while a save compares the
/// old and new record sets inside its transaction.
fn policy_for_path_in_records(records: &[LibraryPathRecord], raw: &str) -> PathIdentityPolicy {
    let projected: Vec<PolicyRecord> = records
        .iter()
        .filter(|record| !record.forgotten)
        .map(|record| {
            let path_text = record.last_mount_path.to_string_lossy();
            PolicyRecord {
                root_key: path_key_for(&path_text, record.path_policy),
                policy: record.path_policy,
            }
        })
        .collect();
    policy_from_records(&projected, raw)
}

/// The columns every Library Path record read selects, in
/// [`library_path_record_from_row`] order.
const LIBRARY_PATH_RECORD_COLUMNS: &str = "id, label, last_mount_path, path_in_volume, \
    kind, identity_source, identity_value, policy_bits, last_seen_nanos, forgotten, \
    marker_opt_in, label_confirmed";

/// Read every Library Path record row in registration (`position`) order.
pub(crate) fn load_library_path_records(
    conn: &Connection,
) -> rusqlite::Result<Vec<LibraryPathRecord>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {LIBRARY_PATH_RECORD_COLUMNS} FROM library_path_records
         ORDER BY position, rowid"
    ))?;
    let rows = stmt.query_map([], library_path_record_from_row)?;
    rows.collect()
}

/// A legacy path row without a record (for example a row written by an older
/// build between migration and record save) loads as a Local record with the
/// platform default policy and the path as its label, mirroring migration
/// 030's backfill.
fn backfill_orphan_library_paths(
    conn: &Connection,
    records: &mut Vec<LibraryPathRecord>,
) -> rusqlite::Result<()> {
    let raw_path_rows: Vec<(i64, String)> = {
        let mut stmt = conn.prepare("SELECT rowid, path FROM library_paths ORDER BY rowid")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (rowid, raw_path) in raw_path_rows {
        if records
            .iter()
            .any(|record| record.last_mount_path.to_string_lossy() == raw_path)
        {
            continue;
        }
        let mut id = format!("lp-{rowid}");
        let mut suffix = 1_u32;
        while records.iter().any(|record| record.id == id) {
            id = format!("lp-{rowid}-{suffix}");
            suffix += 1;
        }
        records.push(LibraryPathRecord {
            id,
            label: raw_path.clone(),
            last_mount_path: PathBuf::from(raw_path),
            path_in_volume: String::new(),
            kind: LibraryPathKind::Local,
            identity_source: VolumeIdentitySource::LocalPath,
            identity_value: None,
            path_policy: platform_default_policy(),
            last_seen: None,
            forgotten: false,
            marker_opt_in: false,
            label_confirmed: false,
        });
    }
    Ok(())
}

fn library_path_record_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<LibraryPathRecord> {
    let kind_text: String = row.get(4)?;
    let source_text: String = row.get(5)?;
    let last_seen_nanos: Option<i64> = row.get(8)?;
    let forgotten: i64 = row.get(9)?;
    Ok(LibraryPathRecord {
        id: row.get(0)?,
        label: row.get(1)?,
        last_mount_path: PathBuf::from(row.get::<_, String>(2)?),
        path_in_volume: row.get(3)?,
        kind: LibraryPathKind::from_str(&kind_text).unwrap_or(LibraryPathKind::Local),
        identity_source: VolumeIdentitySource::from_str(&source_text)
            .unwrap_or(VolumeIdentitySource::LocalPath),
        identity_value: row.get(6)?,
        path_policy: PathIdentityPolicy::from_bits(policy_bits_from_i64(row.get(7)?)),
        last_seen: last_seen_nanos.map(system_time_from_nanos),
        forgotten: forgotten != 0,
        marker_opt_in: row.get::<_, i64>(10)? != 0,
        label_confirmed: row.get::<_, i64>(11)? != 0,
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
    /// The store opened and migrated, but the store-open maintenance step
    /// (the one-time incremental auto-vacuum conversion) failed. The file is
    /// intact — a disk-full or transient failure is not corruption — so it is
    /// refused for this launch and left exactly as it was; the next launch
    /// retries rather than renaming an intact store aside.
    Maintenance(StoreError),
}

impl OpenFailure {
    /// The store error this failure surfaces as. All are fatal to a user, and
    /// the recovery decision has already been made by then.
    fn into_store_error(self) -> StoreError {
        match self {
            Self::Integrity(err) | Self::Corruption(err) | Self::Maintenance(err) => err,
        }
    }
}

/// The shared `SQLite` connection backing the `Application Store`.
///
/// A cheaply clonable handle: every clone shares the one mutex-guarded
/// connection and all four session generations, so any clone can serve any
/// of the store ports.
#[derive(Clone)]
pub struct SqliteStore {
    conn: std::sync::Arc<std::sync::Mutex<Connection>>,
    library_generation: StoreGeneration,
    playlist_generation: StoreGeneration,
    fingerprint_generation: StoreGeneration,
    fidelity_generation: StoreGeneration,
    /// Sender for `BackendEvents`-side change notifications. Writes are
    /// best-effort (`send()` — dropped receivers are fine) and happen
    /// exactly beside the corresponding generation bump.
    changes: Sender<StoreChanged>,
}

impl SqliteStore {
    /// Open (creating it when missing) the store at `path`, configure the
    /// connection for durability, and apply every pending migration.
    ///
    /// A fresh store is created with `auto_vacuum = INCREMENTAL`; a store
    /// created before that mode existed is converted once, after its
    /// migrations and before this returns, so the conversion completes before
    /// Session Projections are wired. Later opens skip it.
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
    /// the one this build derives from the embedded SQL — and a failed
    /// store-open maintenance step are both returned as fatal errors with the
    /// file left exactly as it was: no rename-aside, no fresh store, nothing
    /// thrown away over a bookkeeping disagreement or a transient maintenance
    /// failure.
    pub fn open_and_migrate(
        path: &std::path::Path,
        changes_tx: Sender<StoreChanged>,
    ) -> Result<Self, StoreError> {
        match Self::try_open_and_migrate(path, changes_tx.clone()) {
            Ok(store) => Ok(store),
            // The file is readable (or opened and migrated) but this build
            // refused or could not finish opening it: leave the file exactly
            // as it was rather than treating either as corruption.
            Err(failure @ (OpenFailure::Integrity(_) | OpenFailure::Maintenance(_))) => {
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
        f: impl FnOnce(&mut Connection) -> rusqlite::Result<T>,
    ) -> Result<T, StoreError> {
        let mut conn = self.conn.lock_or_recover();
        f(&mut conn).map_err(|e| op_error("store query failed", e))
    }

    /// Run a read-only store operation with the connection locked for the
    /// duration of the call (recovering from a poisoned lock). Unlike
    /// [`Self::with_connection`], `f` returns the store's own [`StoreError`]
    /// so a port can report a domain refusal directly. The relocation
    /// preview selection uses this; the lock is released before any
    /// filesystem probe.
    pub(crate) fn with_read_connection<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let conn = self.conn.lock_or_recover();
        f(&conn)
    }

    /// Stored Track paths whose derived `path_key` lies under `root` under
    /// an explicit `policy`, selected through `idx_tracks_path_key` and
    /// ordered by raw path. This is the indexed selection ticket 06's
    /// relocation preview uses for its affected-Track set; it never scans the
    /// whole `tracks` table.
    ///
    /// # Errors
    /// Returns a [`StoreError`] when the query fails.
    pub fn track_ids_under_root_policy(
        &self,
        root: &std::path::Path,
        policy: PathIdentityPolicy,
    ) -> Result<Vec<TrackId>, StoreError> {
        let root_text = root.to_string_lossy().into_owned();
        let membership = RootMembership::for_policy(&root_text, policy);
        self.with_connection(|conn| {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT path FROM tracks WHERE {} ORDER BY path",
                RootMembership::SQL
            ))?;
            let rows = stmt.query_map(membership.params(), |row| {
                Ok(TrackId(row.get::<_, String>(0)?))
            })?;
            rows.collect()
        })
        .map_err(|e| op_error("failed to select tracks under a root", e))
    }

    /// Rebuild every stored Track's derived `path_key` from its raw path,
    /// resolving each Track's policy from the Library Path records (or the
    /// platform default outside every record). Public adapter entry point for
    /// tests and policy-changing callers; the same operation is on the
    /// [`LibraryMutationStore`] port.
    ///
    /// # Errors
    /// Returns a [`StoreError`] when the rebuild transaction fails.
    pub fn rebuild_track_path_keys(&mut self) -> Result<usize, StoreError> {
        <Self as LibraryMutationStore>::rebuild_track_path_keys(self)
    }

    /// Recompute every stored Track's derived `path_key` under one explicit
    /// `policy`. Public adapter entry point for tests and policy-changing
    /// callers; the same operation is on the [`LibraryMutationStore`] port.
    ///
    /// # Errors
    /// Returns a [`StoreError`] when the recompute transaction fails.
    pub fn recompute_track_path_keys(
        &mut self,
        policy: PathIdentityPolicy,
    ) -> Result<usize, StoreError> {
        <Self as LibraryMutationStore>::recompute_track_path_keys(self, policy)
    }

    /// Stamp the platform default policy onto the Local records migration 030
    /// backfilled from path-only rows, then clear the pending marker. The
    /// marker is written by the migration because checksummed SQL cannot know
    /// the platform; the update runs once per upgrade.
    fn finish_library_path_backfill(conn: &Connection) -> Result<(), StoreError> {
        in_tx(conn, |conn| {
            let pending: Option<String> = conn
                .query_row(
                    "SELECT value FROM store_metadata WHERE key = ?1",
                    ["library_path_policy_backfill_pending"],
                    |row| row.get(0),
                )
                .optional()?;
            if pending.is_some() {
                let bits = platform_default_policy().bits();
                conn.execute(
                    "UPDATE library_path_records
                     SET policy_bits = ?1
                     WHERE kind = 'local' AND identity_source = 'local_path' AND policy_bits = 0",
                    [i64::from(bits)],
                )?;
                conn.execute(
                    "DELETE FROM store_metadata WHERE key = ?1",
                    ["library_path_policy_backfill_pending"],
                )?;
            }
            Ok(())
        })
        .map_err(|e| op_error("failed to finish the Library Path policy backfill", e))
    }

    /// Rebuild every Track's derived key when the stored keys are absent
    /// (a store upgraded through migration 030, or a row inserted before the
    /// key existed). One indexed existence probe on the normal open.
    fn rebuild_path_keys_if_needed(conn: &Connection) -> Result<(), StoreError> {
        let empty: i64 = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM tracks WHERE path_key = '')",
                [],
                |row| row.get(0),
            )
            .map_err(|e| op_error("failed to check track path keys", e))?;
        if empty != 0 {
            in_tx(conn, Self::rebuild_track_path_keys_in_tx)
                .map_err(|e| op_error("failed to rebuild track path keys", e))?;
        }
        Ok(())
    }

    /// Rebuild every Track's `path_key` from its raw path under the policy
    /// resolved for it from the Library Path records (or the platform default
    /// outside every record). Returns the number of rows whose key changed.
    pub(crate) fn rebuild_track_path_keys_in_tx(conn: &Connection) -> rusqlite::Result<usize> {
        let records = load_library_path_records(conn)?;
        rewrite_path_keys_in_tx(
            conn,
            "SELECT rowid, path, path_key FROM tracks ORDER BY rowid",
            (),
            |path| policy_for_path_in_records(&records, path),
        )
    }

    /// Recompute every Track's `path_key` from its raw path under one explicit
    /// `policy`. Returns the number of rows whose key changed.
    fn recompute_track_path_keys_in_tx(
        conn: &Connection,
        policy: PathIdentityPolicy,
    ) -> rusqlite::Result<usize> {
        rewrite_path_keys_in_tx(
            conn,
            "SELECT rowid, path, path_key FROM tracks ORDER BY rowid",
            (),
            |_| policy,
        )
    }

    /// The Track keys affected by a Library Path record save: for every
    /// record added, removed, re-rooted, re-policied, or forgotten/re-enabled,
    /// select the Tracks under its old root with the policy that was in
    /// effect before the save (indexed on the stored keys), then write each
    /// Track's key under the policy now in effect. Returns rows changed.
    fn recompute_track_path_keys_for_records(
        conn: &Connection,
        old: &[LibraryPathRecord],
        new: &[LibraryPathRecord],
    ) -> rusqlite::Result<usize> {
        let old_by_id: HashMap<&str, &LibraryPathRecord> = old
            .iter()
            .map(|record| (record.id.as_str(), record))
            .collect();
        let new_by_id: HashMap<&str, &LibraryPathRecord> = new
            .iter()
            .map(|record| (record.id.as_str(), record))
            .collect();
        let mut affected: Vec<String> = Vec::new();
        let mut push_affected = |raw: &std::path::Path| {
            let text = raw.to_string_lossy().into_owned();
            if !text.is_empty() && !affected.contains(&text) {
                affected.push(text);
            }
        };
        for new_record in new {
            match old_by_id.get(new_record.id.as_str()) {
                Some(old_record) => {
                    let path_changed = old_record.last_mount_path != new_record.last_mount_path;
                    let policy_changed = old_record.path_policy != new_record.path_policy;
                    let forgotten_changed = old_record.forgotten != new_record.forgotten;
                    if path_changed || policy_changed || forgotten_changed {
                        if path_changed {
                            push_affected(&old_record.last_mount_path);
                        }
                        push_affected(&new_record.last_mount_path);
                    }
                }
                None => push_affected(&new_record.last_mount_path),
            }
        }
        for old_record in old {
            if !new_by_id.contains_key(old_record.id.as_str()) {
                push_affected(&old_record.last_mount_path);
            }
        }
        if affected.is_empty() {
            return Ok(0);
        }
        let mut updated = 0;
        for root_raw in affected {
            let old_policy = policy_for_path_in_records(old, &root_raw);
            let membership = RootMembership::for_policy(&root_raw, old_policy);
            updated += rewrite_path_keys_in_tx(
                conn,
                &format!(
                    "SELECT rowid, path, path_key FROM tracks WHERE {}",
                    RootMembership::SQL
                ),
                membership.params(),
                |path| policy_for_path_in_records(new, path),
            )?;
        }
        // A policy change can relax or tighten comparison rules: a Track whose
        // stored spelling differed from the root under the old policy may only
        // become (or stop being) a member under the new one, so the indexed
        // old-policy selection above cannot find it. Recompute every Track's
        // key under the new records when any policy changed; unchanged keys
        // are skipped, so only affected rows are written.
        let any_policy_changed = old.iter().any(|old_record| {
            new.iter().any(|new_record| {
                old_record.id == new_record.id && old_record.path_policy != new_record.path_policy
            })
        });
        if any_policy_changed {
            updated += rewrite_path_keys_in_tx(
                conn,
                "SELECT rowid, path, path_key FROM tracks",
                (),
                |path| policy_for_path_in_records(new, path),
            )?;
        }
        Ok(updated)
    }

    /// Fill in missing ids for records about to be written: an unchanged raw
    /// path keeps its old id; otherwise a deterministic id is derived from
    /// the path and disambiguated against the batch's other ids.
    fn prepare_library_path_records(
        old: &[LibraryPathRecord],
        records: &[LibraryPathRecord],
    ) -> Vec<LibraryPathRecord> {
        let mut prepared = records.to_vec();
        let mut used: HashSet<String> = HashSet::new();
        for record in &prepared {
            if !record.id.is_empty() {
                used.insert(record.id.clone());
            }
        }
        for record in &mut prepared {
            if !record.id.is_empty() {
                continue;
            }
            if let Some(previous) = old
                .iter()
                .find(|existing| {
                    !existing.id.is_empty() && existing.last_mount_path == record.last_mount_path
                })
                .map(|existing| existing.id.clone())
            {
                record.id = previous;
            }
            if record.id.is_empty() {
                record.id = library_path_id_for(&record.last_mount_path);
            }
            let base = record.id.clone();
            let mut suffix = 1_u32;
            while used.contains(&record.id) {
                record.id = format!("{base}-{suffix}");
                suffix += 1;
            }
            used.insert(record.id.clone());
        }
        prepared
    }

    /// Replace the Library Path record table and its legacy path table in the
    /// open transaction, then recompute affected Track keys. Returns the
    /// number of Track keys changed.
    fn write_library_path_records_in_tx(
        conn: &Connection,
        old: &[LibraryPathRecord],
        prepared: &[LibraryPathRecord],
    ) -> rusqlite::Result<usize> {
        conn.execute("DELETE FROM library_path_records", [])?;
        conn.execute("DELETE FROM library_paths", [])?;
        let mut insert_record = conn.prepare_cached(
            "INSERT INTO library_path_records(
                id, label, last_mount_path, path_in_volume, kind, identity_source,
                identity_value, policy_bits, last_seen_nanos, forgotten, position,
                marker_opt_in, label_confirmed
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        )?;
        let mut insert_path = conn.prepare_cached("INSERT INTO library_paths(path) VALUES (?1)")?;
        for (index, record) in prepared.iter().enumerate() {
            let path_text = record.last_mount_path.to_string_lossy().into_owned();
            insert_record.execute(rusqlite::params![
                record.id,
                record.label,
                path_text,
                record.path_in_volume,
                record.kind.as_str(),
                record.identity_source.as_str(),
                record.identity_value,
                i64::from(record.path_policy.bits()),
                record.last_seen.map(nanos_from_system_time),
                i64::from(record.forgotten),
                i64::try_from(index).unwrap_or(i64::MAX),
                i64::from(record.marker_opt_in),
                i64::from(record.label_confirmed),
            ])?;
            if !record.forgotten {
                insert_path.execute([&path_text])?;
            }
        }
        Self::recompute_track_path_keys_for_records(conn, old, prepared)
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

    /// The session fingerprint generation handle this store's fingerprints
    /// queries answer and its mutations bump. Shared across clones like the
    /// Library and Playlist counters; no `StoreChanged` notice rides beside
    /// it — the duplicate projection observes the counter directly.
    pub(crate) fn fingerprint_generation_handle(&self) -> StoreGeneration {
        self.fingerprint_generation.clone()
    }

    /// Record whether a fingerprint mutation committed by bumping the session
    /// fingerprint generation exactly on commit. No Library change notice is
    /// sent: a running Pass's batches must not make Library listings and
    /// detail reads refetch; the duplicate projection observes this counter
    /// directly beside the Library generation.
    fn bump_fingerprint_generation_on_commit(&self, committed: bool) {
        if committed {
            self.fingerprint_generation.bump();
        }
    }

    /// The session fidelity generation handle this store's Passport writes
    /// bump. Shared across clones like the Library, Playlist, and Fingerprint
    /// counters.
    pub(crate) fn fidelity_generation_handle(&self) -> StoreGeneration {
        self.fidelity_generation.clone()
    }

    /// Record whether a fidelity batch committed by bumping the session
    /// fidelity generation and pushing [`StoreChanged::Fidelity`] beside the
    /// bump. Library mutations never reach here, and fidelity writes never
    /// touch the Library generation or its notice.
    fn bump_fidelity_generation_on_commit(&self, committed: bool) {
        if committed {
            let generation = self.fidelity_generation.bump();
            let _ = self.changes.send(StoreChanged::Fidelity(generation));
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

    /// Move the three non-Library session generations a committed relocation
    /// changes — Playlist (entry Track references), Fingerprint (path-keyed
    /// rows), and Fidelity (path-keyed rows) — exactly once. The Library
    /// generation and its [`StoreChanged::Library`] notice already ride on
    /// the relocation transaction's [`Self::mutate`] call; this runs only
    /// after that call returned `Ok`.
    pub(crate) fn bump_relocation_generations_after_commit(&self) {
        self.bump_playlist_generation_on_commit(true);
        self.bump_fingerprint_generation_on_commit(true);
        self.bump_fidelity_generation_on_commit(true);
    }

    fn configure_and_migrate(
        mut conn: Connection,
        changes: Sender<StoreChanged>,
    ) -> Result<Self, OpenFailure> {
        // A fresh database must take incremental auto-vacuum BEFORE its first
        // page/table is written — including before `journal_mode = WAL`,
        // which starts writing the header and would make a later
        // `PRAGMA auto_vacuum` need a VACUUM. Existing stores skip this and
        // are converted after their migrations below.
        if Self::is_fresh_database(&conn).map_err(OpenFailure::Corruption)? {
            conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")
                .map_err(|e| {
                    OpenFailure::Corruption(op_error(
                        "failed to enable incremental auto-vacuum on a fresh store",
                        e,
                    ))
                })?;
        }
        Self::configure_connection(&mut conn).map_err(OpenFailure::Corruption)?;
        Self::run_migrations(&conn)?;
        // Migration 030 leaves the platform default policy for backfilled
        // Local rows and the rebuilt Track keys to this adapter step, because
        // migration SQL is checksummed and cannot know the platform or run the
        // Rust path normalization. Both steps are idempotent and run before
        // any session projection is wired.
        Self::finish_library_path_backfill(&conn).map_err(OpenFailure::Maintenance)?;
        Self::rebuild_path_keys_if_needed(&conn).map_err(OpenFailure::Maintenance)?;
        // One-time conversion for stores created before incremental
        // auto-vacuum: after migration 25 and before the store is returned
        // (and so before Session Projections are wired). `VACUUM` cannot run
        // inside the migration runner's transaction, which is why this lives
        // in the store-open step. A fresh store (set above) and every store
        // converted on an earlier launch already report mode 2 and skip it.
        Self::ensure_incremental_auto_vacuum(&conn)?;
        Ok(Self {
            conn: std::sync::Arc::new(std::sync::Mutex::new(conn)),
            library_generation: StoreGeneration::new(),
            playlist_generation: StoreGeneration::new(),
            fingerprint_generation: StoreGeneration::new(),
            fidelity_generation: StoreGeneration::new(),
            changes,
        })
    }

    /// Whether the database file has no pages yet — SQLite's definition of an
    /// empty database, before any table or WAL header has been written.
    fn is_fresh_database(conn: &Connection) -> Result<bool, StoreError> {
        let pages: i64 = conn
            .pragma_query_value(None, "page_count", |row| row.get(0))
            .map_err(|e| op_error("failed to read the Application Store page count", e))?;
        Ok(pages == 0)
    }

    /// The connection's current `auto_vacuum` mode: 0 = NONE, 1 = FULL,
    /// 2 = INCREMENTAL.
    fn auto_vacuum_mode(conn: &Connection) -> Result<i64, StoreError> {
        conn.pragma_query_value(None, "auto_vacuum", |row| row.get(0))
            .map_err(|e| op_error("failed to read the Application Store auto-vacuum mode", e))
    }

    /// Convert a store created before this feature to
    /// `auto_vacuum = INCREMENTAL`, once.
    ///
    /// SQLite can only change a non-empty database's auto-vacuum mode through
    /// a full `VACUUM`; the migration runner runs each migration inside one
    /// transaction and `VACUUM` cannot run there, so this follows the
    /// migrations in the store-open step. Every subsequent open sees mode 2
    /// and returns without touching the file. A failure is
    /// [`OpenFailure::Maintenance`], never corruption: the file is intact and
    /// stays in place for the next launch to retry.
    fn ensure_incremental_auto_vacuum(conn: &Connection) -> Result<(), OpenFailure> {
        if Self::auto_vacuum_mode(conn).map_err(OpenFailure::Maintenance)? == 2 {
            return Ok(());
        }
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")
            .map_err(|e| {
                OpenFailure::Maintenance(op_error("failed to enable incremental auto-vacuum", e))
            })?;
        conn.execute_batch("VACUUM;").map_err(|e| {
            OpenFailure::Maintenance(op_error(
                "failed to convert the Application Store to incremental auto-vacuum",
                e,
            ))
        })?;
        let converted = Self::auto_vacuum_mode(conn).map_err(OpenFailure::Maintenance)?;
        if converted != 2 {
            return Err(OpenFailure::Maintenance(StoreError::InvalidOperation(
                format!(
                    "failed to convert the Application Store to incremental auto-vacuum: \
                     auto_vacuum reports mode {converted}"
                ),
            )));
        }
        Ok(())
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
        // Keep the read path off per-page file reads on large libraries:
        // a bounded page cache plus a memory map the OS can reclaim.
        conn.pragma_update(None, "cache_size", -65536_i64)
            .map_err(|e| op_error("failed to size the page cache", e))?;
        // Best-effort: a filesystem or VFS that cannot memory-map must not
        // kill the store — the pragma is a read-path optimization, and a
        // failure here previously funneled into the corruption-recovery path.
        if let Err(e) = conn.pragma_update(None, "mmap_size", 536_870_912_i64) {
            tracing::warn!("Failed to enable memory-mapped I/O for the Application Store: {e}");
        }
        // Checkpoint the WAL at 32 MB instead of the default 1000 pages
        // (4 MB). A full-library rescan writes roughly a 30 MB WAL; the
        // default cadence would flush and fsync the whole file mid-scan
        // several times. Durability is unchanged — synchronous=NORMAL and
        // the write-ahead log still rule — only when the checkpoint runs
        // moves.
        conn.pragma_update(None, "wal_autocheckpoint", 8000_i64)
            .map_err(|e| op_error("failed to set the WAL checkpoint cadence", e))?;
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

        for migration in embedded_migrations() {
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

impl StoreMaintenance for SqliteStore {
    /// Issue `PRAGMA incremental_vacuum(N)` with `pages` as the per-call
    /// bound under one short connection-lock acquisition, reporting the pages
    /// (and logical bytes) truncated by this call and the freelist left over.
    ///
    /// In WAL mode the database file's on-disk size shrinks to match after a
    /// checkpoint. A store not in incremental auto-vacuum mode reclaims
    /// nothing (`pages_reclaimed == 0`).
    fn incremental_vacuum_pages(&mut self, pages: u32) -> Result<VacuumBytes, StoreError> {
        if pages == 0 {
            return Ok(VacuumBytes::default());
        }
        self.with_connection(|conn| {
            let page_size: i64 = conn.pragma_query_value(None, "page_size", |row| row.get(0))?;
            let pages_before: i64 =
                conn.pragma_query_value(None, "page_count", |row| row.get(0))?;
            // `PRAGMA incremental_vacuum(N)` produces one result row per page
            // it reclaims. Stepping only the first row (as a bare `execute`
            // would) truncates one page per call regardless of N, so the
            // statement must be stepped to completion for a bounded batch.
            {
                let mut statement = conn.prepare(&format!("PRAGMA incremental_vacuum({pages})"))?;
                let mut rows = statement.query([])?;
                while rows.next()?.is_some() {}
            }
            let pages_after: i64 = conn.pragma_query_value(None, "page_count", |row| row.get(0))?;
            let free_after: i64 =
                conn.pragma_query_value(None, "freelist_count", |row| row.get(0))?;
            let reclaimed = pages_before.saturating_sub(pages_after).max(0);
            let page_size = u64::try_from(page_size.max(0)).unwrap_or_default();
            let pages_reclaimed = u32::try_from(reclaimed).unwrap_or(u32::MAX);
            Ok(VacuumBytes {
                pages_reclaimed,
                bytes_reclaimed: u64::from(pages_reclaimed).saturating_mul(page_size),
                remaining_free_pages: u32::try_from(free_after.max(0)).unwrap_or(u32::MAX),
            })
        })
    }

    /// Checkpoint the write-ahead log into the database and truncate it, so
    /// pages truncated by the bounded incremental vacuum shrink the on-disk
    /// `riff.sqlite3` file. A busy WAL returns an error naming the blocking
    /// checkpoint count instead of claiming the file shrank.
    fn checkpoint_truncate(&mut self) -> Result<(), StoreError> {
        self.with_connection(|conn| {
            let busy: i64 =
                conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
            if busy != 0 {
                return Err(store_refusal(format!(
                    "WAL checkpoint(TRUNCATE) did not complete: {busy} checkpoint(s) blocked it"
                )));
            }
            Ok(())
        })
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
    /// history and `ReplayGain` columns excluded from the update branch, so
    /// rescans refresh file facts without ever touching history or a stored
    /// measurement. A new row imports the file's four `ReplayGain` tags.
    fn apply_scan_batch(&mut self, tracks: &[Track]) -> Result<usize, StoreError> {
        self.mutate(
            SessionGeneration::Library,
            Result::is_ok,
            "failed to apply scan batch",
            |conn| Self::apply_scan_batch_with_overrides_in_tx(conn, tracks),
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

    /// Remove each Track row in one immediate durable transaction. Deleting a
    /// Track cascades its fingerprint, fidelity, and ignore rows through the
    /// schema foreign keys; the orphan cleanup and genre rebuild keep the
    /// browse aggregates in step.
    fn remove_tracks(&mut self, ids: &[TrackId]) -> Result<usize, StoreError> {
        if ids.is_empty() {
            return Ok(0);
        }
        self.mutate(
            SessionGeneration::Library,
            Result::is_ok,
            "failed to remove tracks",
            |conn| {
                let mut removed = 0;
                let mut delete = conn.prepare_cached("DELETE FROM tracks WHERE path = ?1")?;
                for id in ids {
                    removed += delete.execute([&id.0])?;
                }
                drop(delete);
                Self::delete_orphaned_parents(conn)?;
                Self::reload_genre_counts(conn)?;
                Ok(removed)
            },
        )
    }

    /// Insert one ignore row per pair in one immediate durable transaction.
    /// `INSERT OR IGNORE` makes a repeated ignore a no-op that does not bump
    /// the Library generation.
    fn ignore_duplicate_pairs(
        &mut self,
        pairs: &[(TrackId, TrackId)],
    ) -> Result<usize, StoreError> {
        if pairs.is_empty() {
            return Ok(0);
        }
        let ignored_at = nanos_from_system_time(SystemTime::now());
        self.mutate(
            SessionGeneration::Library,
            |written| matches!(written, Ok(inserted) if *inserted > 0),
            "failed to record ignored duplicate pairs",
            |conn| {
                let mut inserted = 0;
                let mut insert = conn.prepare_cached(
                    "INSERT OR IGNORE INTO duplicate_ignores
                     (track_a, track_b, ignored_at_nanos) VALUES (?1, ?2, ?3)",
                )?;
                for (a, b) in pairs {
                    inserted += insert.execute(rusqlite::params![a.0, b.0, ignored_at])?;
                }
                Ok(inserted)
            },
        )
    }

    /// Delete one ignore row per pair in one immediate durable transaction.
    fn restore_duplicate_pairs(
        &mut self,
        pairs: &[(TrackId, TrackId)],
    ) -> Result<usize, StoreError> {
        if pairs.is_empty() {
            return Ok(0);
        }
        self.mutate(
            SessionGeneration::Library,
            |written| matches!(written, Ok(deleted) if *deleted > 0),
            "failed to restore ignored duplicate pairs",
            |conn| {
                let mut deleted = 0;
                let mut delete = conn.prepare_cached(
                    "DELETE FROM duplicate_ignores WHERE track_a = ?1 AND track_b = ?2",
                )?;
                for (a, b) in pairs {
                    deleted += delete.execute(rusqlite::params![a.0, b.0])?;
                }
                Ok(deleted)
            },
        )
    }

    /// One immediate durable transaction for a tag edit: the override rows,
    /// the sparse `ReplayGain` columns, the effective projection, and the
    /// album year/genre re-derivation plus orphan cleanup commit together or
    /// not at all. Unknown tracks and no-op edits write nothing and bump no
    /// generation.
    fn apply_tag_edit(
        &mut self,
        id: &TrackId,
        edit: &TagEdit,
        replaygain: &ReplayGainTags,
    ) -> Result<TagEditCommit, StoreError> {
        self.mutate(
            SessionGeneration::Library,
            |result| matches!(result, Ok(TagEditCommit::Applied)),
            "failed to apply tag edit",
            |conn| Self::apply_tag_edit_in_tx(conn, id, edit, replaygain),
        )
    }

    /// One immediate durable transaction per batch for the `ReplayGain`
    /// Pass's measured facts: the four analysis columns by path, nothing
    /// else.
    fn apply_replaygain_batch(&mut self, tracks: &[Track]) -> Result<usize, StoreError> {
        self.mutate(
            SessionGeneration::Library,
            Result::is_ok,
            "failed to commit the measured ReplayGain values",
            |conn| Self::apply_replaygain_batch_in_tx(conn, tracks),
        )
    }

    /// Rebuild every Track's derived key from its raw path under the policy
    /// resolved from the Library Path records. Internal index maintenance:
    /// no session generation moves.
    fn rebuild_track_path_keys(&mut self) -> Result<usize, StoreError> {
        self.mutate(
            SessionGeneration::None,
            |_| false,
            "failed to rebuild track path keys",
            Self::rebuild_track_path_keys_in_tx,
        )
    }

    /// Recompute every Track's derived key under one explicit policy.
    /// Internal index maintenance: no session generation moves.
    fn recompute_track_path_keys(
        &mut self,
        policy: PathIdentityPolicy,
    ) -> Result<usize, StoreError> {
        self.mutate(
            SessionGeneration::None,
            |_| false,
            "failed to recompute track path keys",
            |conn| Self::recompute_track_path_keys_in_tx(conn, policy),
        )
    }

    /// One immediate durable transaction removing exactly the root's tracks,
    /// their orphaned parents, the root's own Library Path record, and its
    /// legacy `library_paths` row. Playlist entries are deliberately untouched
    /// — dangling references are valid product behavior.
    ///
    /// Which stored paths belong to the root is the one policy-key membership
    /// rule the folder reads (`folder_has_audio`, `folder_track_count`,
    /// `tracks_in_folder`, ...) answer: [`PATH_KEY_MEMBERSHIP_SQL`] over the
    /// indexed derived `path_key`, with the policy resolved for `root` from
    /// the Library Path records. The delete therefore removes exactly the rows
    /// the reads report: a case- or Unicode-different stored spelling is
    /// selected under the root's policy, a trailing-separator or bare root
    /// spelling trims normally, a metacharacter-bearing (`%`, `_`, `#`) name
    /// is literal, while a sibling sharing a byte prefix (`m:\music` vs
    /// `m:\music2\...`) never matches. The record and legacy path row for the
    /// root are matched by raw spelling or policy key, because the caller may
    /// spell the same root with different case or separators.
    fn remove_library_path(&mut self, root: &std::path::Path) -> Result<usize, StoreError> {
        let root_text = root.to_string_lossy().into_owned();
        self.mutate(
            SessionGeneration::Library,
            Result::is_ok,
            "failed to remove library path",
            |conn| {
                let policy = policy_for_path(conn, &root_text)?;
                let membership = RootMembership::for_policy(&root_text, policy);
                let count = conn.execute(
                    &format!("DELETE FROM tracks WHERE {}", RootMembership::SQL),
                    membership.params(),
                )?;
                Self::delete_orphaned_parents(conn)?;
                Self::reload_genre_counts(conn)?;

                // The record and legacy path rows may carry a different raw
                // spelling of the same root (case, separators, trailing slash);
                // match both the raw spelling and policy-key equality.
                let records = load_library_path_records(conn)?;
                for record in records {
                    let record_text = record.last_mount_path.to_string_lossy();
                    let same_key = path_key_for(&record_text, record.path_policy)
                        == path_key_for(&root_text, record.path_policy);
                    if record_text == root_text || same_key {
                        conn.execute(
                            "DELETE FROM library_path_records WHERE id = ?1",
                            [&record.id],
                        )?;
                    }
                }
                let mut stored_paths_stmt = conn.prepare("SELECT path FROM library_paths")?;
                let stored_paths: Vec<String> = stored_paths_stmt
                    .query_map([], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<_>>()?;
                for stored in stored_paths {
                    if stored == root_text || path_key_for(&stored, policy) == membership.root_key()
                    {
                        conn.execute("DELETE FROM library_paths WHERE path = ?1", [&stored])?;
                    }
                }
                Ok(count)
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
                    conn.execute("DELETE FROM track_genre_counts", [])?;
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
pub(crate) fn op_error(context: &str, e: impl std::fmt::Display) -> StoreError {
    StoreError::InvalidOperation(format!("{context}: {e}"))
}

/// Which session generation a committed store mutation moves, and which
/// [`StoreChanged`] notice rides out beside that bump (ADR 0002).
///
/// The store's four counters are independent on purpose — a playlist entry
/// edit must never invalidate a Library projection, a fingerprint batch
/// must never invalidate Library listings, and a fidelity write must move
/// neither — so the target is named by each mutation instead of being
/// derived from it. [`None`](Self::None) is the durable write no Session
/// Projection keys on.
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
    /// The session fingerprint generation
    /// (`FingerprintQueryStore::fingerprint_generation`) — the duplicate
    /// projection reads this counter directly beside the Library generation;
    /// no change notice carries it.
    Fingerprints,
    /// The session fidelity generation
    /// ([`FidelityStore::fidelity_generation`](riff_persistence::store::FidelityStore::fidelity_generation)),
    /// whose notice is [`StoreChanged::Fidelity`].
    Fidelity,
    /// None of the four counters: the write commits durably and nothing
    /// refetches for it — the Settings block and the metadata version stamp.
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
        &self,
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
            SessionGeneration::Fingerprints => {
                self.bump_fingerprint_generation_on_commit(committed(&written));
            }
            SessionGeneration::Fidelity => {
                self.bump_fidelity_generation_on_commit(committed(&written));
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
/// `genre_counts`, `hit_genre_counts`, and `genres_window_on`. The query
/// groups raw genre strings with their track multiplicities so the split and
/// aggregation in Rust run once per distinct string, not once per track.
fn sorted_genre_counts(
    rows: impl Iterator<Item = rusqlite::Result<(String, i64)>>,
) -> rusqlite::Result<Vec<GenreCount>> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for row in rows {
        let (genre, multiplicity) = row?;
        let multiplicity = usize::try_from(multiplicity).unwrap_or(usize::MAX);
        for segment in genre_segments(&genre) {
            let entry = counts.entry(segment.to_string()).or_insert(0);
            *entry = entry.saturating_add(multiplicity);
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
        if tracks.is_empty() {
            return Ok(0);
        }
        // The genre aggregate is updated from the batch's genre changes, not
        // from a per-row trigger: one small table write per distinct genre in
        // the batch keeps scans fast without indexing every track row.
        let old_genres = Self::batch_old_genres(conn, tracks)?;
        let mut insert_artist =
            conn.prepare_cached("INSERT OR IGNORE INTO artists(name, name_lower) VALUES (?1, ?2)")?;
        let mut insert_album = conn.prepare_cached(
            "INSERT OR IGNORE INTO albums(
                album_artist, title, year, genre,
                album_artist_lower, title_lower
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        let mut upsert_track = conn.prepare_cached(SCAN_TRACK_UPSERT_SQL)?;
        let policy_records = load_policy_records(conn)?;
        // A scan batch is ordered by path, so consecutive tracks share their
        // album and artist. Inserting each parent once per distinct key in
        // the batch removes most redundant INSERT OR IGNORE statements while
        // keeping the first-added track's year/genre derivation.
        let mut batch_artists: Vec<String> = Vec::new();
        let mut batch_albums: Vec<(String, String)> = Vec::new();
        let mut batch_genres: HashMap<&str, &str> = HashMap::new();
        let mut genre_deltas: HashMap<&str, i64> = HashMap::new();
        let mut written = 0;
        for track in tracks {
            // Resolved display fallbacks drive grouping and the FK chain;
            // raw optional metadata is stored alongside for exact
            // round-trips (search parity uses the raw values).
            let album_artist_key = track.metadata.display_album_artist();
            let album_title_key = track.metadata.display_album();
            if !batch_artists
                .iter()
                .any(|artist| artist == album_artist_key.as_ref())
            {
                let artist_lower = album_artist_key.to_lowercase();
                insert_artist
                    .execute(rusqlite::params![album_artist_key.as_ref(), artist_lower])?;
                batch_artists.push(album_artist_key.as_ref().to_string());
            }
            let album_is_new = !batch_albums.iter().any(|(artist, title)| {
                artist == album_artist_key.as_ref() && title == album_title_key.as_ref()
            });
            if album_is_new {
                insert_album.execute(rusqlite::params![
                    album_artist_key.as_ref(),
                    album_title_key.as_ref(),
                    track.metadata.year.map(i64::from),
                    track.metadata.genre,
                    album_artist_key.to_lowercase(),
                    album_title_key.to_lowercase(),
                ])?;
                batch_albums.push((
                    album_artist_key.as_ref().to_string(),
                    album_title_key.as_ref().to_string(),
                ));
            }

            let previous_genre = batch_genres
                .get(track.id.0.as_str())
                .copied()
                .or_else(|| old_genres.get(track.id.0.as_str()).map(String::as_str))
                .unwrap_or("");
            let next_genre = track.metadata.genre.as_deref().unwrap_or("");
            if previous_genre != next_genre {
                if !previous_genre.is_empty() {
                    *genre_deltas.entry(previous_genre).or_default() -= 1;
                }
                if !next_genre.is_empty() {
                    *genre_deltas.entry(next_genre).or_default() += 1;
                }
                batch_genres.insert(track.id.0.as_str(), next_genre);
            }
            let search_text = track.metadata.search_text();
            let duration_nanos = track.duration.map(duration_to_nanos);
            let path_policy = policy_from_records(&policy_records, &track.id.0);
            let track_path_key = path_key_for(&track.id.0, path_policy);
            upsert_track.execute(rusqlite::params![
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
                album_artist_key.as_ref(),
                album_title_key.as_ref(),
                // `?21` and away from its `?12`/`?13` siblings on purpose:
                // every position above is bound by number, so reordering
                // to group the three would silently mis-file the columns
                // it shifts — a wrong index compiles and passes clippy.
                track.metadata.replaygain_album_gain.map(f64::from),
                track.metadata.replaygain_album_peak.map(f64::from),
                track_path_key,
            ])?;
            written += 1;
        }
        Self::apply_genre_deltas(conn, genre_deltas)?;
        Ok(written)
    }

    /// The genre each of the batch's paths currently has in the store, empty
    /// string when the row is absent or carries none. Batched in chunks so
    /// the IN-list stays small on rescan windows of thousands of paths.
    fn batch_old_genres(
        conn: &Connection,
        tracks: &[Track],
    ) -> rusqlite::Result<HashMap<String, String>> {
        let mut old_genres: HashMap<String, String> = HashMap::new();
        for chunk in tracks.chunks(500) {
            let mut placeholders = String::new();
            for index in 0..chunk.len() {
                if index > 0 {
                    placeholders.push(',');
                }
                placeholders.push('?');
            }
            let old_sql = format!("SELECT path, genre FROM tracks WHERE path IN ({placeholders})");
            let mut stmt = conn.prepare_cached(&old_sql)?;
            let rows = stmt.query_map(
                rusqlite::params_from_iter(chunk.iter().map(|track| track.id.0.as_str())),
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
            )?;
            for row in rows {
                let (path, genre) = row?;
                old_genres.insert(path, genre.unwrap_or_default());
            }
        }
        Ok(old_genres)
    }

    /// Apply one batch's raw-genre count changes to the aggregate table.
    fn apply_genre_deltas(conn: &Connection, deltas: HashMap<&str, i64>) -> rusqlite::Result<()> {
        let mut add = conn.prepare_cached(
            "INSERT INTO track_genre_counts(genre, tracks) VALUES (?1, ?2)
             ON CONFLICT(genre) DO UPDATE SET tracks = tracks + ?2",
        )?;
        let mut subtract = conn.prepare_cached(
            "UPDATE track_genre_counts SET tracks = tracks + ?2 WHERE genre = ?1",
        )?;
        let mut remove =
            conn.prepare_cached("DELETE FROM track_genre_counts WHERE genre = ?1 AND tracks <= 0")?;
        for (genre, delta) in deltas {
            if delta == 0 {
                continue;
            }
            if delta > 0 {
                add.execute(rusqlite::params![genre, delta])?;
            } else {
                subtract.execute(rusqlite::params![genre, delta])?;
                remove.execute([genre])?;
            }
        }
        Ok(())
    }

    /// Rebuild the raw-genre aggregate from the tracks table. Used after a
    /// bulk removal, where per-batch genre deltas are not available.
    fn reload_genre_counts(conn: &Connection) -> rusqlite::Result<()> {
        conn.execute("DELETE FROM track_genre_counts", [])?;
        conn.execute(
            "INSERT INTO track_genre_counts(genre, tracks)
             SELECT genre, COUNT(*) FROM tracks
             WHERE genre IS NOT NULL AND genre != ''
             GROUP BY genre",
            [],
        )?;
        Ok(())
    }

    /// The four `ReplayGain` facts of every Track, by path, in one prepared
    /// statement. Only the analysis columns move; everything a Track carries
    /// besides them stays as the Store holds it. Must run inside an open
    /// transaction.
    fn apply_replaygain_batch_in_tx(
        conn: &Connection,
        tracks: &[Track],
    ) -> rusqlite::Result<usize> {
        let mut update = conn.prepare_cached(REPLAYGAIN_UPDATE_SQL)?;
        let mut written = 0;
        for track in tracks {
            written += update.execute(rusqlite::params![
                track.metadata.replaygain_track_gain.map(f64::from),
                track.metadata.replaygain_track_peak.map(f64::from),
                track.metadata.replaygain_album_gain.map(f64::from),
                track.metadata.replaygain_album_peak.map(f64::from),
                track.id.0,
            ])?;
        }
        Ok(written)
    }

    /// Delete every album with no remaining tracks, then every artist with no
    /// remaining albums (whole-table `NOT EXISTS` deletes). Albums are deleted
    /// first so an artist's emptiness is judged after its dead albums are gone.
    /// Must run inside an open transaction.
    ///
    /// This is the **bulk-removal** sweep only (remove tracks, remove library
    /// path, clear library). The per-batch scan and tag-edit paths use
    /// [`Self::delete_orphaned_affected_parents`] instead, so a 10-track batch
    /// never re-checks the whole collection; `rules/no-global-orphan-cleanup.yml`
    /// keeps that separation in place.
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

    /// Delete only the **affected** albums left with no remaining tracks, then
    /// only the artists that those albums belonged to when they have no
    /// remaining album (after the deletions above, so an artist's emptiness is
    /// judged with its dead albums already gone). Every delete is a keyed
    /// lookup: an album by its `(album_artist, title)` primary key, a track by
    /// the foreign-key index on `tracks(album_artist_key, album_title_key)`,
    /// and an artist by its `name` primary key. Nothing here scans `albums` or
    /// `artists` whole.
    ///
    /// A shared album or artist is never removed: its remaining track or
    /// remaining album keeps the `NOT EXISTS` false. The scan-batch path
    /// already unions the affected album keys with the previous stored keys
    /// of the batch's tracks, and the tag-edit path does the same, so an album
    /// or artist emptied by this batch is still in `keys`. Must run inside an
    /// open transaction.
    ///
    /// The affected keys are deleted in **chunks** — one statement per chunk,
    /// the album keys through a row-value `IN (VALUES (?,?), …)` over the
    /// `(album_artist, title)` primary key and the artists through a `name IN
    /// (…)` over the `artists.name` primary key — so a batch that touches many
    /// albums costs one statement per chunk instead of one per key. The
    /// row-value IN still plans as a `SEARCH` on the primary key (verified by
    /// the EXPLAIN QUERY PLAN test), never a table scan.
    fn delete_orphaned_affected_parents(
        conn: &Connection,
        keys: &HashSet<(String, String)>,
    ) -> rusqlite::Result<()> {
        const ALBUM_CHUNK: usize = 250;
        const ARTIST_CHUNK: usize = 400;
        let album_artists: HashSet<&str> = keys.iter().map(|(artist, _)| artist.as_str()).collect();
        let album_keys: Vec<(&str, &str)> = keys
            .iter()
            .map(|(album_artist, album_title)| (album_artist.as_str(), album_title.as_str()))
            .collect();
        for chunk in album_keys.chunks(ALBUM_CHUNK) {
            let mut placeholders = String::new();
            for index in 0..chunk.len() {
                if index > 0 {
                    placeholders.push(',');
                }
                placeholders.push_str("(?,?)");
            }
            let sql = format!(
                "DELETE FROM albums
                 WHERE (album_artist, title) IN (VALUES {placeholders})
                   AND NOT EXISTS (
                     SELECT 1 FROM tracks
                     WHERE tracks.album_artist_key = albums.album_artist
                       AND tracks.album_title_key = albums.title
                 )"
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            stmt.execute(rusqlite::params_from_iter(chunk.iter().flat_map(
                |(album_artist, album_title)| {
                    [
                        rusqlite::types::Value::Text((*album_artist).to_owned()),
                        rusqlite::types::Value::Text((*album_title).to_owned()),
                    ]
                },
            )))?;
        }
        let artists: Vec<&str> = album_artists.into_iter().collect();
        for chunk in artists.chunks(ARTIST_CHUNK) {
            let mut placeholders = String::new();
            for index in 0..chunk.len() {
                if index > 0 {
                    placeholders.push(',');
                }
                placeholders.push('?');
            }
            let sql = format!(
                "DELETE FROM artists
                 WHERE name IN ({placeholders})
                   AND NOT EXISTS (SELECT 1 FROM albums WHERE albums.album_artist = artists.name)"
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            stmt.execute(rusqlite::params_from_iter(
                chunk
                    .iter()
                    .map(|name| rusqlite::types::Value::Text((*name).to_owned())),
            ))?;
        }
        Ok(())
    }

    /// The scan-batch body with the user's stored overrides merged into each
    /// scanned track's effective metadata: the imported base goes to
    /// `track_source_tags` and `tracks` receives the projection.
    fn apply_scan_batch_with_overrides_in_tx(
        conn: &Connection,
        tracks: &[Track],
    ) -> rusqlite::Result<usize> {
        if tracks.is_empty() {
            return Ok(0);
        }
        let paths: Vec<String> = tracks.iter().map(|track| track.id.0.clone()).collect();
        let overrides = Self::load_overrides_in_tx(conn, &paths)?;
        let mut affected_albums = Self::load_album_keys_in_tx(conn, &paths)?;
        let effective: Vec<Track> = tracks
            .iter()
            .map(|track| {
                let mut effective = track.clone();
                if let Some(changes) = overrides.get(&track.id.0) {
                    effective.metadata = track.metadata.with_overrides(changes);
                }
                effective
            })
            .collect();
        let written = Self::apply_scan_batch_in_tx(conn, &effective)?;
        Self::upsert_source_tags_in_tx(conn, tracks)?;
        for track in &effective {
            affected_albums.insert((
                track.metadata.display_album_artist().into_owned(),
                track.metadata.display_album().into_owned(),
            ));
        }
        Self::refresh_albums_in_tx(conn, &affected_albums)?;
        Ok(written)
    }

    /// Tag-edit body shared with the transaction wrapper above: write only the
    /// overrides whose effective value actually moves, materialize the
    /// effective row, and re-derive the albums the track left or joined.
    fn apply_tag_edit_in_tx(
        conn: &Connection,
        id: &TrackId,
        edit: &TagEdit,
        replaygain: &ReplayGainTags,
    ) -> rusqlite::Result<TagEditCommit> {
        let current: Option<Track> = {
            let mut stmt = conn.prepare_cached(TRACK_BY_PATH_SQL)?;
            let mut rows = stmt.query_map([&id.0], track_from_row)?;
            rows.next().transpose()?
        };
        let Some(current) = current else {
            return Ok(TagEditCommit::TrackUnknown);
        };
        let previous_keys: Option<(String, String)> = conn
            .query_row(
                "SELECT album_artist_key, album_title_key FROM tracks WHERE path = ?1",
                [&id.0],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        let changed: Vec<TagOverride> = edit
            .changes()
            .into_iter()
            .filter(|change| change.field.get(&current.metadata) != change.value)
            .collect();
        let rg_dirty = replaygain
            .track_gain
            .is_some_and(|value| current.metadata.replaygain_track_gain != Some(value))
            || replaygain
                .track_peak
                .is_some_and(|value| current.metadata.replaygain_track_peak != Some(value))
            || replaygain
                .album_gain
                .is_some_and(|value| current.metadata.replaygain_album_gain != Some(value))
            || replaygain
                .album_peak
                .is_some_and(|value| current.metadata.replaygain_album_peak != Some(value));
        if changed.is_empty() && !rg_dirty {
            return Ok(TagEditCommit::Unchanged);
        }

        Self::ensure_source_row_in_tx(conn, &current)?;
        {
            let mut upsert = conn.prepare_cached(
                "INSERT INTO track_tag_edits(path, field, text_value, number_value)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(path, field) DO UPDATE SET
                    text_value = excluded.text_value,
                    number_value = excluded.number_value",
            )?;
            for change in &changed {
                let (text_value, number_value): (Option<&str>, Option<i64>) = match &change.value {
                    Some(TagValue::Text(text)) => (Some(text.as_str()), None),
                    Some(TagValue::Number(number)) => (None, Some(i64::from(*number))),
                    None => (None, None),
                };
                upsert.execute(rusqlite::params![
                    id.0,
                    change.field.id(),
                    text_value,
                    number_value
                ])?;
            }
        }

        let mut effective = current;
        edit.apply_to(&mut effective.metadata);
        replaygain.apply_to(&mut effective.metadata);
        Self::apply_scan_batch_in_tx(conn, std::slice::from_ref(&effective))?;
        if rg_dirty {
            Self::apply_replaygain_batch_in_tx(conn, std::slice::from_ref(&effective))?;
        }

        let mut affected_albums = HashSet::new();
        if let Some(old) = previous_keys {
            affected_albums.insert(old);
        }
        affected_albums.insert((
            effective.metadata.display_album_artist().into_owned(),
            effective.metadata.display_album().into_owned(),
        ));
        Self::refresh_albums_in_tx(conn, &affected_albums)?;
        Ok(TagEditCommit::Applied)
    }

    /// Every stored user override for `paths`, grouped by path. A row whose
    /// field identifier this build does not know is a corrupt store and is
    /// refused rather than skipped.
    fn load_overrides_in_tx(
        conn: &Connection,
        paths: &[String],
    ) -> rusqlite::Result<HashMap<String, Vec<TagOverride>>> {
        let mut overrides: HashMap<String, Vec<TagOverride>> = HashMap::new();
        for chunk in paths.chunks(500) {
            let mut sql = String::from(
                "SELECT path, field, text_value, number_value FROM track_tag_edits WHERE path IN (",
            );
            for index in 0..chunk.len() {
                if index > 0 {
                    sql.push(',');
                }
                sql.push('?');
            }
            sql.push(')');
            let mut stmt = conn.prepare_cached(&sql)?;
            let rows = stmt.query_map(
                rusqlite::params_from_iter(chunk.iter().map(String::as_str)),
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                    ))
                },
            )?;
            for row in rows {
                let (path, field_id, text_value, number_value) = row?;
                let Some(field) = TagField::from_id(&field_id) else {
                    return Err(rusqlite::Error::FromSqlConversionFailure(
                        1,
                        rusqlite::types::Type::Text,
                        Box::new(StoreError::InvalidOperation(format!(
                            "track_tag_edits row for `{path}` names unknown field `{field_id}`"
                        ))),
                    ));
                };
                let value = if field.is_numeric() {
                    narrow_u32(number_value).map(TagValue::Number)
                } else {
                    text_value.map(TagValue::Text)
                };
                overrides
                    .entry(path)
                    .or_default()
                    .push(TagOverride { field, value });
            }
        }
        Ok(overrides)
    }

    /// The stored effective album keys of the existing rows among `paths`.
    fn load_album_keys_in_tx(
        conn: &Connection,
        paths: &[String],
    ) -> rusqlite::Result<HashSet<(String, String)>> {
        let mut keys = HashSet::new();
        for chunk in paths.chunks(500) {
            let mut sql = String::from(
                "SELECT album_artist_key, album_title_key FROM tracks WHERE path IN (",
            );
            for index in 0..chunk.len() {
                if index > 0 {
                    sql.push(',');
                }
                sql.push('?');
            }
            sql.push(')');
            let mut stmt = conn.prepare_cached(&sql)?;
            let rows = stmt.query_map(
                rusqlite::params_from_iter(chunk.iter().map(String::as_str)),
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )?;
            for row in rows {
                keys.insert(row?);
            }
        }
        Ok(keys)
    }

    /// Write each scanned track's imported base metadata into
    /// `track_source_tags`.
    fn upsert_source_tags_in_tx(conn: &Connection, tracks: &[Track]) -> rusqlite::Result<()> {
        let mut upsert = conn.prepare_cached(
            "INSERT INTO track_source_tags(
                path, title, artist, album, album_artist,
                track_number, disc_number, genre, year, composer, comment
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(path) DO UPDATE SET
                title = excluded.title, artist = excluded.artist,
                album = excluded.album, album_artist = excluded.album_artist,
                track_number = excluded.track_number, disc_number = excluded.disc_number,
                genre = excluded.genre, year = excluded.year,
                composer = excluded.composer, comment = excluded.comment",
        )?;
        for track in tracks {
            upsert.execute(rusqlite::params![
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
            ])?;
        }
        Ok(())
    }

    /// Seed the base row for a Track that predates `track_source_tags` (a
    /// raw-seeded legacy row) from its current effective metadata, so an
    /// override always has a base to merge onto.
    fn ensure_source_row_in_tx(conn: &Connection, track: &Track) -> rusqlite::Result<()> {
        conn.execute(
            "INSERT OR IGNORE INTO track_source_tags(
                path, title, artist, album, album_artist,
                track_number, disc_number, genre, year, composer, comment
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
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
            ],
        )?;
        Ok(())
    }

    /// Re-derive year/genre for every affected album from its first-added
    /// remaining track, then drop the affected albums left empty plus the
    /// artists they belonged to that are left without albums, so a track
    /// moving between albums cannot leave phantoms behind. Scoped to the
    /// affected keys — the scan batch and the tag edit both pass the previous
    /// stored keys unioned with the effective keys.
    fn refresh_albums_in_tx(
        conn: &Connection,
        keys: &HashSet<(String, String)>,
    ) -> rusqlite::Result<()> {
        for (album_artist, album_title) in keys {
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
        Self::delete_orphaned_affected_parents(conn, keys)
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

/// Literal for the track columns every read selects, so static SQL can
/// splice it with `concat!` without rebuilding a query string per call.
macro_rules! track_columns_lit {
    () => {
        "path, title, artist, album, album_artist,
            track_number, disc_number, genre, year, composer, comment,
            replaygain_track_gain, replaygain_track_peak,
            duration_nanos, sample_rate, channels,
            play_count, last_played_nanos, date_added_nanos, search_text, favorite,
            replaygain_album_gain, replaygain_album_peak"
    };
}

pub(crate) use track_columns_lit;

/// The track columns every read selects, in [`track_from_row`] order.
const TRACK_COLUMNS: &str = track_columns_lit!();

/// Single-track primary-key lookup, prepared once through the statement
/// cache and reused for every playback resolve.
const TRACK_BY_PATH_SQL: &str = concat!(
    "SELECT ",
    track_columns_lit!(),
    " FROM tracks WHERE path = ?1"
);

/// Scan-batch track upsert. History columns (`play_count`, `last_played`,
/// `date_added`, `favorite`) are excluded from the update branch so a rescan
/// refreshes metadata without touching user history, and the four
/// `ReplayGain` columns are excluded too, so a rescan never rewrites a
/// stored measurement with whatever the file's tags say.
const SCAN_TRACK_UPSERT_SQL: &str = "INSERT INTO tracks(
    path, path_key, title, artist, album, album_artist,
    track_number, disc_number, genre, year, composer, comment,
    replaygain_track_gain, replaygain_track_peak,
    duration_nanos, sample_rate, channels,
    play_count, last_played_nanos, date_added_nanos,
    search_text, album_artist_key, album_title_key,
    replaygain_album_gain, replaygain_album_peak
 ) VALUES (
    ?1, ?23, ?2, ?3, ?4, ?5,
    ?6, ?7, ?8, ?9, ?10, ?11,
    ?12, ?13,
    ?14, ?15, ?16,
    0, NULL, ?17,
    ?18, ?19, ?20,
    ?21, ?22
 )
 ON CONFLICT(path) DO UPDATE SET
    path_key = ?23,
    title = ?2, artist = ?3, album = ?4, album_artist = ?5,
    track_number = ?6, disc_number = ?7, genre = ?8, year = ?9,
    composer = ?10, comment = ?11,
    duration_nanos = ?14, sample_rate = ?15, channels = ?16,
    search_text = ?18, album_artist_key = ?19, album_title_key = ?20";

/// The one statement that writes a Track's four `ReplayGain` facts. Shared by
/// the Pass's batch commit and a Tag Edit that carries them, so both write the
/// same columns the same way. All four move together: the caller passes the
/// pairs it is not editing as the Store already holds them.
const REPLAYGAIN_UPDATE_SQL: &str = "UPDATE tracks SET
    replaygain_track_gain = ?1, replaygain_track_peak = ?2,
    replaygain_album_gain = ?3, replaygain_album_peak = ?4
 WHERE path = ?5";

/// How many columns [`TRACK_COLUMNS`] expands to; result rows that append
/// extra columns after them (e.g. the playlist-entries LEFT JOIN) index
/// past this.
const TRACK_COLUMN_COUNT: usize = 23;

/// A track carries a genre: the column is not `NULL` and not the empty
/// string. Every genre read filters on this one predicate — a missing genre
/// and an empty one both aggregate into nothing — and it reads the same
/// whether it opens a `WHERE` or joins an `AND`.
const HAS_GENRE_SQL: &str = "genre IS NOT NULL AND genre != ''";

/// One album's membership in a genre, mirroring `genre_contains` over the
/// `;`-separated genre string of its member tracks: whitespace is stripped
/// from both the stored segments and the target, and the wrapped delimiter
/// match is exact per segment (no substring match across a delimiter). Used
/// by the genre album drill-down's keyset window and key page alike, so the
/// two can never disagree about which albums belong to the listing.
fn genre_membership_sql(album_alias: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM tracks t \
         WHERE t.album_artist_key = {album_alias}.album_artist \
           AND t.album_title_key = {album_alias}.title \
           AND t.genre IS NOT NULL AND t.genre != '' \
           AND instr(';' || replace(replace(t.genre, ' ', ''), char(9), '') || ';', \
                     ';' || replace(replace(?, ' ', ''), char(9), '') || ';') > 0)"
    )
}

/// One keyset window over an already-materialized listing in listing order.
///
/// `identity` names a row's unique tiebreak identity (a genre name, an artist
/// name): an `after` anchor slices the rows after that row, a `before` anchor
/// the rows before it (returned in listing order, not reversed), and `Start`
/// the listing's first rows, capped by `limit`. The materialized listings
/// (the Genres root and a genre's artists) slice their rows in Rust rather
/// than through SQL keyset predicates, so this is the one place their anchor
/// windows are computed.
fn anchor_window_over<T: Clone>(
    rows: &[T],
    window: &ListingWindow,
    limit: usize,
    identity: impl Fn(&T) -> String,
) -> Vec<T> {
    let (start, end) = match window {
        ListingWindow::Start => (0, limit.min(rows.len())),
        ListingWindow::After(anchor) => {
            let start = rows
                .iter()
                .position(|row| identity(row) == anchor.id)
                .map_or(rows.len(), |position| position + 1);
            (start, start.saturating_add(limit).min(rows.len()))
        }
        ListingWindow::Before(anchor) => {
            let end = rows
                .iter()
                .position(|row| identity(row) == anchor.id)
                .unwrap_or(rows.len());
            (end.saturating_sub(limit), end)
        }
    };
    rows[start..end].to_vec()
}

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

/// The path separators that cut a component boundary in a raw stored path,
/// matching how `Path::components` splits on each platform. Used only to
/// recover the raw spelling of a child component after membership and depth
/// were decided on the normalized `path_key`.
#[cfg(windows)]
const FOLDER_SEPARATORS: &[char] = &['\\', '/'];
#[cfg(not(windows))]
const FOLDER_SEPARATORS: &[char] = &['/'];

/// The key prefix every descendant key extends: a root key that already ends
/// in `/` (lone root `/`, drive root `c:/`) is its own prefix; any other root
/// key gains the component separator.
fn descendant_prefix(root_key: &str) -> String {
    if root_key.ends_with('/') {
        root_key.to_string()
    } else {
        format!("{root_key}/")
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
pub(crate) fn track_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Track> {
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
            let mut stmt = conn.prepare_cached(TRACK_BY_PATH_SQL)?;
            let mut rows = stmt.query_map([&id.0], track_from_row)?;
            rows.next().transpose()
        })
        .map_err(|e| op_error("failed to resolve track", e))
    }

    fn existing_track_ids(&self, ids: &[TrackId]) -> Result<HashSet<TrackId>, StoreError> {
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        self.with_connection(|conn| {
            let mut found = HashSet::with_capacity(ids.len());
            for chunk in ids.chunks(500) {
                let mut sql = String::from("SELECT path FROM tracks WHERE path IN (");
                for index in 0..chunk.len() {
                    if index > 0 {
                        sql.push(',');
                    }
                    sql.push('?');
                }
                sql.push(')');
                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt.query_map(
                    rusqlite::params_from_iter(chunk.iter().map(|id| id.0.as_str())),
                    |row| row.get::<_, String>(0),
                )?;
                for row in rows {
                    found.insert(TrackId(row?));
                }
            }
            Ok(found)
        })
        .map_err(|e| op_error("failed to check existing tracks", e))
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

    fn tracks_anchor_page(
        &self,
        order: TrackListOrder,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Track>, StoreError> {
        self.read_page(|conn| {
            let total = Self::track_count_on(conn)?;
            let rows = Self::tracks_anchor_window_on(conn, order, &window, limit)?;
            Ok((total, rows))
        })
    }

    fn tracks_anchor_window(
        &self,
        order: TrackListOrder,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Track>, StoreError> {
        self.read_window(|conn| Self::tracks_anchor_window_on(conn, order, &window, limit))
    }

    fn tracks_keys_page(
        &self,
        order: TrackListOrder,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<TrackId>, StoreError> {
        self.read_window(|conn| Self::tracks_keys_page_on(conn, order, &window, limit))
    }

    /// Every Track id, path-ascending — the canonical flat ordering
    /// (ADR 0003) Queue Fill loads into the Playback Queue.
    fn all_track_ids(&self) -> Result<Vec<TrackId>, StoreError> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare_cached("SELECT path FROM tracks ORDER BY path ASC")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0).map(TrackId))?;
            rows.collect()
        })
        .map_err(|e| op_error("failed to list track ids", e))
    }

    fn duplicate_ignores(&self) -> Result<Vec<(TrackId, TrackId)>, StoreError> {
        self.with_connection(|conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT track_a, track_b FROM duplicate_ignores
                 ORDER BY track_a ASC, track_b ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    TrackId(row.get::<_, String>(0)?),
                    TrackId(row.get::<_, String>(1)?),
                ))
            })?;
            rows.collect()
        })
        .map_err(|e| op_error("failed to list ignored duplicate pairs", e))
    }

    fn search_anchor_page(
        &self,
        query: &str,
        order: TrackListOrder,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Track>, StoreError> {
        self.read_page(|conn| {
            let total = Self::search_count_on(conn, query)?;
            let rows = Self::search_anchor_window_on(conn, query, order, &window, limit)?;
            Ok((total, rows))
        })
    }

    fn search_anchor_window(
        &self,
        query: &str,
        order: TrackListOrder,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Track>, StoreError> {
        self.read_window(|conn| Self::search_anchor_window_on(conn, query, order, &window, limit))
    }

    fn search_keys_page(
        &self,
        query: &str,
        order: TrackListOrder,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<TrackId>, StoreError> {
        self.read_window(|conn| Self::search_keys_page_on(conn, query, order, &window, limit))
    }

    // --- Custom Smart Playlist reads (rule trees as SQL) ------------------

    fn custom_smart_playlist_anchor_page(
        &self,
        tree: &RuleTree,
        order: TrackListOrder,
        needle: Option<&str>,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Track>, StoreError> {
        // Compiled outside the connection, like every Rule read: an unreadable
        // tree is refused before any SQL is prepared.
        let predicate = rule_sql::compile(tree, needle)?;
        self.read_page(|conn| {
            let total = Self::rule_tree_count_on(conn, &predicate)?;
            let rows = Self::rule_tree_anchor_window_on(conn, &predicate, order, &window, limit)?;
            Ok((total, rows))
        })
    }

    fn custom_smart_playlist_anchor_window(
        &self,
        tree: &RuleTree,
        order: TrackListOrder,
        needle: Option<&str>,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Track>, StoreError> {
        // Compiled outside the connection, like every Rule read: an unreadable
        // tree is refused before any SQL is prepared.
        let predicate = rule_sql::compile(tree, needle)?;
        self.read_window(|conn| {
            Self::rule_tree_anchor_window_on(conn, &predicate, order, &window, limit)
        })
    }

    fn custom_smart_playlist_keys_page(
        &self,
        tree: &RuleTree,
        order: TrackListOrder,
        needle: Option<&str>,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<TrackId>, StoreError> {
        let predicate = rule_sql::compile(tree, needle)?;
        self.read_window(|conn| {
            Self::rule_tree_keys_page_on(conn, &predicate, order, &window, limit)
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
            // is over the split entries, so the narrow aggregate table's raw
            // strings split in Rust.
            let mut stmt = conn.prepare_cached("SELECT genre FROM track_genre_counts")?;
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
        self.with_connection(|conn| Self::genre_counts_on(conn))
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

    fn hit_albums_anchor_page(
        &self,
        query: &str,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Album>, StoreError> {
        self.read_page(|conn| {
            let total = Self::hit_albums_count_on(conn, query)?;
            let rows = Self::hit_albums_anchor_window_on(conn, query, &window, limit)?;
            Ok((total, rows))
        })
    }

    fn hit_albums_anchor_window(
        &self,
        query: &str,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Album>, StoreError> {
        self.read_window(|conn| Self::hit_albums_anchor_window_on(conn, query, &window, limit))
    }

    fn hit_albums_keys_page(
        &self,
        query: &str,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<String>, StoreError> {
        self.read_window(|conn| Self::hit_albums_keys_page_on(conn, query, &window, limit))
    }

    fn hit_artists_anchor_page(
        &self,
        query: &str,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Artist>, StoreError> {
        self.read_page(|conn| {
            let total = Self::hit_artists_count_on(conn, query)?;
            let rows = Self::hit_artists_anchor_window_on(conn, query, &window, limit)?;
            Ok((total, rows))
        })
    }

    fn hit_artists_anchor_window(
        &self,
        query: &str,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Artist>, StoreError> {
        self.read_window(|conn| Self::hit_artists_anchor_window_on(conn, query, &window, limit))
    }

    fn hit_artists_keys_page(
        &self,
        query: &str,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<String>, StoreError> {
        self.read_window(|conn| Self::hit_artists_keys_page_on(conn, query, &window, limit))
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

    fn hit_albums_in_genre(&self, genre: &str, query: &str) -> Result<Vec<Album>, StoreError> {
        self.with_connection(|conn| {
            let needle = query.to_lowercase();
            let mut albums = Self::genre_scoped_hit_albums(conn, genre, &needle)?;
            Self::attach_genre_hit_track_ids(conn, genre, &needle, &mut albums)?;
            Ok(albums)
        })
        .map_err(|e| op_error("failed to list hit albums in genre", e))
    }

    fn hit_artists_in_genre(&self, genre: &str, query: &str) -> Result<Vec<Artist>, StoreError> {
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
            // keeps every hit genre-bearing track and groups raw strings, the
            // segments split in Rust.
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT genre, COUNT(*) FROM tracks
                 WHERE instr(search_text, ?1) > 0
                   AND {HAS_GENRE_SQL}
                 GROUP BY genre"
            ))?;
            let rows = stmt.query_map([needle], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            sorted_genre_counts(rows)
        })
        .map_err(|e| op_error("failed to aggregate hit genres", e))
    }

    // --- Paged browse reads (paginate-browse-columns) ----------------------
    //
    // Anchored windows + authoritative totals for the browse columns and the
    // genre drill-downs, ordered purely in SQL. The `direction` lands in the
    // `ORDER BY` so a window stays aligned when the sort reverses.

    fn artists_anchor_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Artist>, StoreError> {
        self.read_page(|conn| {
            let total = Self::artists_count_on(conn)?;
            let rows = Self::artists_anchor_window_on(conn, direction, &window, limit)?;
            Ok((total, rows))
        })
    }

    fn artists_anchor_window(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Artist>, StoreError> {
        self.read_window(|conn| Self::artists_anchor_window_on(conn, direction, &window, limit))
    }

    fn artists_keys_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<String>, StoreError> {
        self.read_window(|conn| Self::artists_keys_page_on(conn, direction, &window, limit))
    }

    fn albums_anchor_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Album>, StoreError> {
        self.read_page(|conn| {
            let total = Self::albums_count_on(conn)?;
            let rows = Self::albums_anchor_window_on(conn, direction, &window, limit)?;
            Ok((total, rows))
        })
    }

    fn albums_anchor_window(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Album>, StoreError> {
        self.read_window(|conn| Self::albums_anchor_window_on(conn, direction, &window, limit))
    }

    fn albums_keys_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<String>, StoreError> {
        self.read_window(|conn| Self::albums_keys_page_on(conn, direction, &window, limit))
    }

    fn genres_anchor_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<GenreCount>, StoreError> {
        self.read_page(|conn| {
            let entries = Self::genres_listing_on(conn, direction)?;
            let total = entries.len();
            let rows = Self::genres_anchor_window_on(&entries, &window, limit);
            Ok((total, rows))
        })
    }

    fn genres_anchor_window(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<GenreCount>, StoreError> {
        self.read_window(|conn| {
            let entries = Self::genres_listing_on(conn, direction)?;
            Ok(Self::genres_anchor_window_on(&entries, &window, limit))
        })
    }

    fn genres_keys_page(
        &self,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<String>, StoreError> {
        self.read_window(|conn| {
            let entries = Self::genres_listing_on(conn, direction)?;
            Ok(Self::genres_keys_page_on(&entries, &window, limit))
        })
    }

    fn artists_in_genre_anchor_page(
        &self,
        genre: &str,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Artist>, StoreError> {
        self.read_page(|conn| {
            let total = Self::artists_in_genre_count_on(conn, genre)?;
            let artists = Self::artists_in_genre_listing_on(conn, genre, direction)?;
            let rows = Self::artists_in_genre_anchor_window_on(&artists, &window, limit);
            Ok((total, rows))
        })
    }

    fn artists_in_genre_anchor_window(
        &self,
        genre: &str,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Artist>, StoreError> {
        self.read_window(|conn| {
            let artists = Self::artists_in_genre_listing_on(conn, genre, direction)?;
            Ok(Self::artists_in_genre_anchor_window_on(
                &artists, &window, limit,
            ))
        })
    }

    fn artists_in_genre_keys_page(
        &self,
        genre: &str,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<String>, StoreError> {
        self.read_window(|conn| {
            let artists = Self::artists_in_genre_listing_on(conn, genre, direction)?;
            Ok(Self::artists_in_genre_keys_page_on(
                &artists, &window, limit,
            ))
        })
    }

    fn artist_albums_in_genre_anchor_page(
        &self,
        artist: &str,
        genre: &str,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Page<Album>, StoreError> {
        self.read_page(|conn| {
            let total = Self::artist_albums_in_genre_count_on(conn, artist, genre)?;
            let rows = Self::artist_albums_in_genre_anchor_window_on(
                conn, artist, genre, direction, &window, limit,
            )?;
            Ok((total, rows))
        })
    }

    fn artist_albums_in_genre_anchor_window(
        &self,
        artist: &str,
        genre: &str,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<Album>, StoreError> {
        self.read_window(|conn| {
            Self::artist_albums_in_genre_anchor_window_on(
                conn, artist, genre, direction, &window, limit,
            )
        })
    }

    fn artist_albums_in_genre_keys_page(
        &self,
        artist: &str,
        genre: &str,
        direction: SortDirection,
        window: ListingWindow,
        limit: usize,
    ) -> Result<Vec<String>, StoreError> {
        self.read_window(|conn| {
            Self::artist_albums_in_genre_keys_page_on(
                conn, artist, genre, direction, &window, limit,
            )
        })
    }

    /// Indexed existence check over the derived comparison keys: the folder
    /// key itself or any key extending it at a component boundary, under the
    /// policy resolved for `folder` from the Library Path records.
    fn folder_has_audio(&self, folder: &std::path::Path) -> Result<bool, StoreError> {
        let folder_text = folder.to_string_lossy().into_owned();
        self.with_connection(|conn| {
            let membership = RootMembership::from_store(conn, &folder_text)?;
            let exists: i64 = conn
                .prepare_cached(&format!(
                    "SELECT EXISTS(SELECT 1 FROM tracks WHERE {})",
                    RootMembership::SQL
                ))?
                .query_row(membership.params(), |row| row.get(0))?;
            Ok(exists > 0)
        })
        .map_err(|e| op_error("folder probe failed", e))
    }

    /// Indexed component-boundary membership combined with the flat search's
    /// literal substring semantics over the derived lowercased search text.
    fn folder_has_search_match(
        &self,
        folder: &std::path::Path,
        query: &str,
    ) -> Result<bool, StoreError> {
        let needle = query.to_lowercase();
        let folder_text = folder.to_string_lossy().into_owned();
        self.with_connection(|conn| {
            let membership = RootMembership::from_store(conn, &folder_text)?;
            let exists: i64 = conn
                .prepare_cached(&format!(
                    "SELECT EXISTS(
                        SELECT 1 FROM tracks
                        WHERE {} AND instr(search_text, ?4) > 0
                     )",
                    RootMembership::SQL
                ))?
                .query_row(
                    rusqlite::params![
                        membership.params()[0],
                        membership.params()[1],
                        membership.params()[2],
                        needle
                    ],
                    |row| row.get(0),
                )?;
            Ok(exists > 0)
        })
        .map_err(|e| op_error("folder search failed", e))
    }

    /// How many tracks live under `folder` (component-wise membership over
    /// the indexed policy key, exactly like
    /// [`Self::track_ids_in_folder_tree`]) — the per-music-folder count the
    /// Settings Library pane shows. One scalar `COUNT` over the indexed
    /// membership predicate; a sibling sharing a byte-prefix (`a` vs `ab`)
    /// never matches.
    fn folder_track_count(&self, folder: &std::path::Path) -> Result<usize, StoreError> {
        let folder_text = folder.to_string_lossy().into_owned();
        self.with_connection(|conn| {
            let membership = RootMembership::from_store(conn, &folder_text)?;
            conn.query_row(
                &format!("SELECT COUNT(*) FROM tracks WHERE {}", RootMembership::SQL),
                membership.params(),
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

    /// Tracks whose parent is exactly `folder`. Membership and direct-child
    /// depth are decided on the normalized `path_key` (the candidate must be
    /// a strict descendant of the folder key and its remainder must hold no
    /// further separator), while the returned Track rows keep their raw
    /// stored paths. Within one parent directory, filename byte order equals
    /// full-path byte order, so the SQL ordering reproduces the former
    /// number-then-filename sort exactly.
    fn tracks_in_folder(&self, folder: &std::path::Path) -> Result<Vec<Track>, StoreError> {
        let folder_text = folder.to_string_lossy().into_owned();
        self.with_connection(|conn| {
            let membership = RootMembership::from_store(conn, &folder_text)?;
            let prefix_chars =
                i64::try_from(descendant_prefix(membership.root_key()).chars().count())
                    .unwrap_or(i64::MAX);
            let remainder_start = prefix_chars.saturating_add(1);
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {TRACK_COLUMNS} FROM tracks
                 WHERE {}
                   AND path_key != ?1
                   AND instr(substr(path_key, ?4), '/') = 0
                 ORDER BY {ALBUM_TRACK_ORDER_SQL}",
                RootMembership::SQL
            ))?;
            let rows = stmt.query_map(
                rusqlite::params![
                    membership.params()[0],
                    membership.params()[1],
                    membership.params()[2],
                    remainder_start
                ],
                track_from_row,
            )?;
            rows.collect()
        })
        .map_err(|e| op_error("failed to list folder", e))
    }

    /// Direct child directories with audio. Membership and depth run on the
    /// normalized `path_key`; the raw stored path is then sliced at the same
    /// component depth so the child name keeps its original spelling (on a
    /// case-insensitive or normalizing volume the key may be folded, but the
    /// displayed child directory must not be). A first component counts as a
    /// directory only when something lives deeper beneath it — the structural
    /// stand-in for the former `is_dir()` stat, which excluded files sitting
    /// directly in `folder`.
    fn subdirs_with_audio(&self, folder: &std::path::Path) -> Result<Vec<PathBuf>, StoreError> {
        let folder_text = folder.to_string_lossy().into_owned();
        self.with_connection(|conn| {
            let membership = RootMembership::from_store(conn, &folder_text)?;
            let root_key = membership.root_key().to_owned();
            let prefix = descendant_prefix(&root_key);
            // Number of components the folder itself contributes; the child
            // directory is the component at this index in the raw path and
            // the first component of the key remainder.
            let root_depth = root_key.split('/').filter(|part| !part.is_empty()).count();
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT path, path_key FROM tracks WHERE {}",
                RootMembership::SQL
            ))?;
            let rows = stmt.query_map(membership.params(), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            let mut children: Vec<String> = Vec::new();
            for row in rows {
                let (path, key) = row?;
                let Some(rest) = key.strip_prefix(&prefix) else {
                    continue;
                };
                let Some(end) = rest.find('/') else {
                    // The row is the folder itself or a file directly in it:
                    // no deeper component, so it is not a child directory.
                    continue;
                };
                let key_child = &rest[..end];
                if key_child.is_empty() {
                    continue;
                }
                // Recover the raw spelling of the child from the stored path;
                // fall back to the normalized component when the raw path
                // does not line up (e.g. a non-UTF-8 lossy round-trip).
                let raw_child = path
                    .split(FOLDER_SEPARATORS)
                    .filter(|part| !part.is_empty())
                    .nth(root_depth)
                    .filter(|part| !part.is_empty())
                    .unwrap_or(key_child);
                children.push(raw_child.to_owned());
            }
            children.sort();
            children.dedup();
            Ok(children
                .into_iter()
                .map(|child| folder.join(child))
                .collect())
        })
        .map_err(|e| op_error("failed to list folder subdirectories", e))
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
            let now_nanos = nanos_from_system_time(SystemTime::now());
            let threshold_nanos = i64::try_from(LOST_GEMS_THRESHOLD.as_nanos()).unwrap_or(i64::MAX);
            let cutoff = now_nanos.saturating_sub(threshold_nanos);
            // One table pass answers all six counts; summing the predicates
            // directly costs one scan instead of six, and COALESCE keeps an
            // empty collection at zero rather than SQL NULL.
            let (favorites, recently_added, most_played, recently_played, never_played, lost_gems): (
                i64,
                i64,
                i64,
                i64,
                i64,
                i64,
            ) = conn.query_row(
                "SELECT
                    COALESCE(SUM(favorite = 1), 0),
                    COALESCE(SUM(date_added_nanos IS NOT NULL), 0),
                    COALESCE(SUM(play_count > 0), 0),
                    COALESCE(SUM(last_played_nanos IS NOT NULL), 0),
                    COALESCE(SUM(play_count = 0), 0),
                    COALESCE(SUM(last_played_nanos IS NULL
                                  OR last_played_nanos < ?1
                                  OR last_played_nanos > ?2), 0)
                 FROM tracks",
                rusqlite::params![cutoff, now_nanos],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )?;
            let count = |value: i64| {
                usize::try_from(value).expect("a smart list count fits in usize")
            };

            Ok(vec![
                (SmartPlaylistKind::Favorites, count(favorites)),
                (SmartPlaylistKind::RecentlyAdded, count(recently_added)),
                (SmartPlaylistKind::MostPlayed, count(most_played)),
                (SmartPlaylistKind::RecentlyPlayed, count(recently_played)),
                (SmartPlaylistKind::NeverPlayed, count(never_played)),
                (SmartPlaylistKind::LostGems, count(lost_gems)),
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

    /// One keyset window of the flat listing on an already-held connection.
    fn tracks_anchor_window_on(
        conn: &Connection,
        order: TrackListOrder,
        window: &ListingWindow,
        limit: usize,
    ) -> rusqlite::Result<Vec<Track>> {
        let (sql, params) = flat_keyset_sql(conn, order, window, limit, false)?;
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), track_from_row)?;
        rows.collect()
    }

    /// One identity-only key page of the flat listing on an already-held
    /// connection.
    fn tracks_keys_page_on(
        conn: &Connection,
        order: TrackListOrder,
        window: &ListingWindow,
        limit: usize,
    ) -> rusqlite::Result<Vec<TrackId>> {
        let (sql, params) = flat_keyset_sql(conn, order, window, limit, true)?;
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
            row.get::<_, String>(0).map(TrackId)
        })?;
        rows.collect()
    }

    /// Every raw stored track path whose derived key lies under `folder` via
    /// the indexed [`PATH_KEY_MEMBERSHIP_SQL`] predicate — including the
    /// folder's own exact key when a row carries it, mirroring the former
    /// `Path::starts_with` membership. The values returned are the raw stored
    /// `path` spellings (never the folded key). Callers that must not see the
    /// folder row skip it while grouping (`subdirs_with_audio` drops empty
    /// remainders).
    fn folder_paths_under(&self, folder: &std::path::Path) -> Result<Vec<String>, StoreError> {
        let folder_text = folder.to_string_lossy().into_owned();
        self.with_connection(|conn| {
            let membership = RootMembership::from_store(conn, &folder_text)?;
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT path FROM tracks WHERE {}",
                RootMembership::SQL
            ))?;
            let rows = stmt.query_map(membership.params(), |row| row.get::<_, String>(0))?;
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

    /// A bounded window read that does not compute the listing's total.
    fn read_window<T>(
        &self,
        read: impl FnOnce(&Connection) -> rusqlite::Result<Vec<T>>,
    ) -> Result<Vec<T>, StoreError> {
        let conn = self.conn.lock_or_recover();
        read(&conn).map_err(|e| op_error("failed to read a listing window", e))
    }

    /// Match count for [`Self::search_anchor_window_on`] on an already-held connection.
    fn search_count_on(conn: &Connection, query: &str) -> rusqlite::Result<usize> {
        let needle = query.to_lowercase();
        conn.query_row(
            "SELECT COUNT(*) FROM tracks WHERE instr(search_text, ?1) > 0",
            [needle],
            |row| row.get::<_, i64>(0),
        )
        .map(count_usize)
    }

    /// The search predicate as a `WHERE`-ready fragment plus its bound value:
    /// the literal-substring test over the derived lowercased `search_text`
    /// column, applied **before** the keyset window so a page cuts its window
    /// out of the filtered answer.
    fn search_filter(query: &str) -> (&'static str, Vec<rusqlite::types::Value>) {
        (
            "instr(search_text, ?) > 0",
            vec![rusqlite::types::Value::Text(query.to_lowercase())],
        )
    }

    /// One keyset window of the search listing on an already-held connection.
    fn search_anchor_window_on(
        conn: &Connection,
        query: &str,
        order: TrackListOrder,
        window: &ListingWindow,
        limit: usize,
    ) -> rusqlite::Result<Vec<Track>> {
        let (filter_sql, filter_params) = Self::search_filter(query);
        let (sql, params) = keyset_sql(
            conn,
            order,
            window,
            limit,
            false,
            Some((filter_sql, filter_params)),
        )?;
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), track_from_row)?;
        rows.collect()
    }

    /// One identity-only key page of the search listing on an already-held
    /// connection.
    fn search_keys_page_on(
        conn: &Connection,
        query: &str,
        order: TrackListOrder,
        window: &ListingWindow,
        limit: usize,
    ) -> rusqlite::Result<Vec<TrackId>> {
        let (filter_sql, filter_params) = Self::search_filter(query);
        let (sql, params) = keyset_sql(
            conn,
            order,
            window,
            limit,
            true,
            Some((filter_sql, filter_params)),
        )?;
        let mut stmt = conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
            row.get::<_, String>(0).map(TrackId)
        })?;
        rows.collect()
    }

    /// The compiled rule predicate's bound values as owned SQL values.
    fn rule_filter(predicate: &Predicate) -> (&str, Vec<rusqlite::types::Value>) {
        let params = predicate
            .params
            .iter()
            .map(|bound| match bound {
                rule_sql::Bound::Text(text) => rusqlite::types::Value::Text(text.clone()),
                rule_sql::Bound::Integer(number) => rusqlite::types::Value::Integer(*number),
            })
            .collect();
        (predicate.sql.as_str(), params)
    }

    /// One keyset window of the Tracks a compiled Rule predicate matches, on
    /// an already-held connection. `prepare`d rather than `prepare_cached`:
    /// the SQL text is as long as the listener's tree, so caching it by text
    /// would keep one entry per distinct tree the listener ever opened.
    fn rule_tree_anchor_window_on(
        conn: &Connection,
        predicate: &Predicate,
        order: TrackListOrder,
        window: &ListingWindow,
        limit: usize,
    ) -> rusqlite::Result<Vec<Track>> {
        let (filter_sql, filter_params) = Self::rule_filter(predicate);
        let (sql, params) = keyset_sql(
            conn,
            order,
            window,
            limit,
            false,
            Some((filter_sql, filter_params)),
        )?;
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), track_from_row)?;
        rows.collect()
    }

    /// One identity-only key page of the Tracks a compiled Rule predicate
    /// matches, on an already-held connection.
    fn rule_tree_keys_page_on(
        conn: &Connection,
        predicate: &Predicate,
        order: TrackListOrder,
        window: &ListingWindow,
        limit: usize,
    ) -> rusqlite::Result<Vec<TrackId>> {
        let (filter_sql, filter_params) = Self::rule_filter(predicate);
        let (sql, params) = keyset_sql(
            conn,
            order,
            window,
            limit,
            true,
            Some((filter_sql, filter_params)),
        )?;
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
            row.get::<_, String>(0).map(TrackId)
        })?;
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

    /// Total hit albums for [`Self::hit_albums_anchor_window_on`] semantics on an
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

    /// Total hit artists for [`Self::hit_artists_anchor_window_on`] semantics
    /// on an already-held connection. A Listing Page calls this instead of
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

    // --- Keyset (anchor) reads of the browse and hit listings --------------
    //
    // The five listings share one keyset descriptor ([`BrowseKeyset`]) and one
    // clause builder ([`browse_keyset_clause`]): the listing's own filter
    // (the hit predicate, or the genre scope) is applied before the keyset
    // window, the comparison mirrors the listing's `ORDER BY` from the anchor
    // row's stored sort values, and a `before` window takes the nearest
    // `limit` rows by the exact reversed order and wraps them back into
    // listing order. Key pages return the identity only, never a decoded row.

    /// The stored sort values of one Album anchor row, by its identity.
    fn album_anchor_values_on(
        conn: &Connection,
        id: &str,
    ) -> rusqlite::Result<Option<Vec<rusqlite::types::Value>>> {
        use rusqlite::types::Value;
        let Some((artist, title)) = riff_persistence::store::album_anchor_id_parts(id) else {
            return Ok(None);
        };
        conn.prepare_cached(
            "SELECT album_artist, COALESCE(year, 0), title FROM albums
             WHERE album_artist = ?1 AND title = ?2",
        )?
        .query_row([artist, title], |row| {
            Ok(vec![
                Value::Text(row.get(0)?),
                Value::Integer(row.get(1)?),
                Value::Text(row.get(2)?),
            ])
        })
        .optional()
    }

    /// The stored sort values of one Album anchor row of the
    /// artist-albums-in-genre drill-down, by its identity: the coalesced year
    /// and the title (the artist is the drill-down's own scope).
    fn album_genre_anchor_values_on(
        conn: &Connection,
        id: &str,
    ) -> rusqlite::Result<Option<Vec<rusqlite::types::Value>>> {
        use rusqlite::types::Value;
        let Some((artist, title)) = riff_persistence::store::album_anchor_id_parts(id) else {
            return Ok(None);
        };
        conn.prepare_cached(
            "SELECT COALESCE(year, 0), title FROM albums
             WHERE album_artist = ?1 AND title = ?2",
        )?
        .query_row([artist, title], |row| {
            Ok(vec![Value::Integer(row.get(0)?), Value::Text(row.get(1)?)])
        })
        .optional()
    }

    /// The stored name of one Artist anchor row, by its identity.
    fn artist_anchor_values_on(
        conn: &Connection,
        id: &str,
    ) -> rusqlite::Result<Option<Vec<rusqlite::types::Value>>> {
        conn.prepare_cached("SELECT name FROM artists WHERE name = ?1")?
            .query_row([id], |row| {
                Ok(vec![rusqlite::types::Value::Text(row.get(0)?)])
            })
            .optional()
    }

    /// The Artists root's keyset order for `direction`.
    fn artists_keyset(direction: SortDirection) -> BrowseKeyset {
        BrowseKeyset {
            columns: vec![(
                BrowseSortKey::Column("name"),
                matches!(direction, SortDirection::Ascending),
            )],
        }
    }

    /// The Albums root's (and hit-albums') keyset order for `direction`: the
    /// mixed browsing order — album artist ascending, coalesced year
    /// descending, title ascending — and its exact reversal.
    fn albums_keyset(direction: SortDirection) -> BrowseKeyset {
        let ascending = matches!(direction, SortDirection::Ascending);
        BrowseKeyset {
            columns: vec![
                (BrowseSortKey::Column("album_artist"), ascending),
                (BrowseSortKey::CoalescedYear, !ascending),
                (BrowseSortKey::Column("title"), ascending),
            ],
        }
    }

    /// The artist-albums-in-genre drill-down's keyset order for `direction`:
    /// coalesced year descending, title ascending, and its exact reversal.
    fn genre_albums_keyset(direction: SortDirection) -> BrowseKeyset {
        let ascending = matches!(direction, SortDirection::Ascending);
        BrowseKeyset {
            columns: vec![
                (BrowseSortKey::CoalescedYear, !ascending),
                (BrowseSortKey::Column("title"), ascending),
            ],
        }
    }

    /// One keyset window of the Artists root on an already-held connection.
    fn artists_anchor_window_on(
        conn: &Connection,
        direction: SortDirection,
        window: &ListingWindow,
        limit: usize,
    ) -> rusqlite::Result<Vec<Artist>> {
        let keyset = Self::artists_keyset(direction);
        let ascending = matches!(direction, SortDirection::Ascending);
        let order = if ascending { "ASC" } else { "DESC" };
        let reverse = if ascending { "DESC" } else { "ASC" };
        let anchor = match window {
            ListingWindow::Start => None,
            ListingWindow::After(a) | ListingWindow::Before(a) => {
                Self::artist_anchor_values_on(conn, &a.id)?
            }
        };
        let (where_sql, params) =
            browse_keyset_clause(&keyset, "ar", anchor.as_deref(), window, limit, None);
        let inner_order = if matches!(window, ListingWindow::Before(_)) {
            reverse
        } else {
            order
        };
        let mut stmt = conn.prepare_cached(&format!(
            "WITH window AS (
                SELECT ar.name FROM artists ar
                WHERE {where_sql}
                ORDER BY ar.name {inner_order} LIMIT ?
             )
             SELECT w.name, a.title
             FROM window w
             LEFT JOIN albums a ON a.album_artist = w.name
             ORDER BY w.name {order}, COALESCE(a.year, 0) DESC, a.title ASC"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?;
        let mut artists: Vec<Artist> = Vec::new();
        for row in rows {
            let (name, title) = row?;
            push_artist_row(&mut artists, name, title);
        }
        Ok(artists)
    }

    /// One identity-only key page of the Artists root on an already-held
    /// connection.
    fn artists_keys_page_on(
        conn: &Connection,
        direction: SortDirection,
        window: &ListingWindow,
        limit: usize,
    ) -> rusqlite::Result<Vec<String>> {
        let keyset = Self::artists_keyset(direction);
        let ascending = matches!(direction, SortDirection::Ascending);
        let order = if ascending { "ASC" } else { "DESC" };
        let reverse = if ascending { "DESC" } else { "ASC" };
        let anchor = match window {
            ListingWindow::Start => None,
            ListingWindow::After(a) | ListingWindow::Before(a) => {
                Self::artist_anchor_values_on(conn, &a.id)?
            }
        };
        let (where_sql, params) =
            browse_keyset_clause(&keyset, "ar", anchor.as_deref(), window, limit, None);
        let inner_order = if matches!(window, ListingWindow::Before(_)) {
            reverse
        } else {
            order
        };
        let mut stmt = conn.prepare_cached(&format!(
            "WITH window AS (
                SELECT ar.name FROM artists ar
                WHERE {where_sql}
                ORDER BY ar.name {inner_order} LIMIT ?
             )
             SELECT w.name FROM window w ORDER BY w.name {order}"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
            row.get::<_, String>(0)
        })?;
        rows.collect()
    }

    /// One keyset window of the Albums root on an already-held connection.
    fn albums_anchor_window_on(
        conn: &Connection,
        direction: SortDirection,
        window: &ListingWindow,
        limit: usize,
    ) -> rusqlite::Result<Vec<Album>> {
        let keyset = Self::albums_keyset(direction);
        let ascending = matches!(direction, SortDirection::Ascending);
        let (artist_order, year_order, title_order) = if ascending {
            ("ASC", "DESC", "ASC")
        } else {
            ("DESC", "ASC", "DESC")
        };
        let anchor = match window {
            ListingWindow::Start => None,
            ListingWindow::After(a) | ListingWindow::Before(a) => {
                Self::album_anchor_values_on(conn, &a.id)?
            }
        };
        let (where_sql, params) =
            browse_keyset_clause(&keyset, "a", anchor.as_deref(), window, limit, None);
        let inner_order = if matches!(window, ListingWindow::Before(_)) {
            keyset.reverse_order_by("a")
        } else {
            keyset.order_by("a")
        };
        let mut stmt = conn.prepare_cached(&format!(
            "WITH window AS (
                SELECT a.album_artist, a.title, a.year, a.genre
                FROM albums a
                WHERE {where_sql}
                ORDER BY {inner_order} LIMIT ?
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
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })?;
        let mut albums: Vec<Album> = Vec::new();
        for row in rows {
            let (artist, title, year, genre, path) = row?;
            push_album_row(&mut albums, artist, title, year, genre, path);
        }
        Ok(albums)
    }

    /// One identity-only key page of the Albums root on an already-held
    /// connection.
    fn albums_keys_page_on(
        conn: &Connection,
        direction: SortDirection,
        window: &ListingWindow,
        limit: usize,
    ) -> rusqlite::Result<Vec<String>> {
        let keyset = Self::albums_keyset(direction);
        let ascending = matches!(direction, SortDirection::Ascending);
        let (artist_order, year_order, title_order) = if ascending {
            ("ASC", "DESC", "ASC")
        } else {
            ("DESC", "ASC", "DESC")
        };
        let anchor = match window {
            ListingWindow::Start => None,
            ListingWindow::After(a) | ListingWindow::Before(a) => {
                Self::album_anchor_values_on(conn, &a.id)?
            }
        };
        let (where_sql, params) =
            browse_keyset_clause(&keyset, "a", anchor.as_deref(), window, limit, None);
        let inner_order = if matches!(window, ListingWindow::Before(_)) {
            keyset.reverse_order_by("a")
        } else {
            keyset.order_by("a")
        };
        let mut stmt = conn.prepare_cached(&format!(
            "WITH window AS (
                SELECT a.album_artist, a.title, a.year
                FROM albums a
                WHERE {where_sql}
                ORDER BY {inner_order} LIMIT ?
             )
             SELECT w.album_artist, w.title FROM window w
             ORDER BY w.album_artist {artist_order}, COALESCE(w.year, 0) {year_order}, w.title {title_order}"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.map(|row| {
            row.map(|(artist, title)| riff_persistence::store::album_anchor_id(&artist, &title))
        })
        .collect()
    }

    /// One keyset window of the hit-album listing on an already-held
    /// connection.
    fn hit_albums_anchor_window_on(
        conn: &Connection,
        query: &str,
        window: &ListingWindow,
        limit: usize,
    ) -> rusqlite::Result<Vec<Album>> {
        let needle = query.to_lowercase();
        let keyset = Self::albums_keyset(SortDirection::Ascending);
        let anchor = match window {
            ListingWindow::Start => None,
            ListingWindow::After(a) | ListingWindow::Before(a) => {
                Self::album_anchor_values_on(conn, &a.id)?
            }
        };
        let (where_sql, params) = browse_keyset_clause(
            &keyset,
            "a",
            anchor.as_deref(),
            window,
            limit,
            Some((
                ALBUM_HIT_SQL,
                vec![rusqlite::types::Value::Text(needle.clone())],
            )),
        );
        let inner_order = if matches!(window, ListingWindow::Before(_)) {
            keyset.reverse_order_by("a")
        } else {
            keyset.order_by("a")
        };
        let mut stmt = conn.prepare_cached(&format!(
            "WITH window AS (
                SELECT a.album_artist, a.title, a.year, a.genre
                FROM albums a
                WHERE {where_sql}
                ORDER BY {inner_order} LIMIT ?
             )
             SELECT w.album_artist, w.title, w.year, w.genre,
                    t.album_title_key, t.path
             FROM window w
             LEFT JOIN tracks t
               ON t.album_artist_key = w.album_artist
              AND t.album_title_key = w.title
              AND instr(t.search_text, ?1) > 0
             ORDER BY w.album_artist ASC, COALESCE(w.year, 0) DESC, w.title ASC,
                      COALESCE(t.track_number, 0) ASC, t.path ASC"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })?;
        let mut albums: Vec<Album> = Vec::new();
        for row in rows {
            let (artist, title, year, genre, path) = row?;
            push_album_row(&mut albums, artist, title, year, genre, path);
        }
        Ok(albums)
    }

    /// One identity-only key page of the hit-album listing on an already-held
    /// connection.
    fn hit_albums_keys_page_on(
        conn: &Connection,
        query: &str,
        window: &ListingWindow,
        limit: usize,
    ) -> rusqlite::Result<Vec<String>> {
        let needle = query.to_lowercase();
        let keyset = Self::albums_keyset(SortDirection::Ascending);
        let anchor = match window {
            ListingWindow::Start => None,
            ListingWindow::After(a) | ListingWindow::Before(a) => {
                Self::album_anchor_values_on(conn, &a.id)?
            }
        };
        let (where_sql, params) = browse_keyset_clause(
            &keyset,
            "a",
            anchor.as_deref(),
            window,
            limit,
            Some((ALBUM_HIT_SQL, vec![rusqlite::types::Value::Text(needle)])),
        );
        let inner_order = if matches!(window, ListingWindow::Before(_)) {
            keyset.reverse_order_by("a")
        } else {
            keyset.order_by("a")
        };
        let mut stmt = conn.prepare_cached(&format!(
            "WITH window AS (
                SELECT a.album_artist, a.title, a.year
                FROM albums a
                WHERE {where_sql}
                ORDER BY {inner_order} LIMIT ?
             )
             SELECT w.album_artist, w.title FROM window w
             ORDER BY w.album_artist ASC, COALESCE(w.year, 0) DESC, w.title ASC"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.map(|row| {
            row.map(|(artist, title)| riff_persistence::store::album_anchor_id(&artist, &title))
        })
        .collect()
    }

    /// One keyset window of the hit-artist listing on an already-held
    /// connection.
    fn hit_artists_anchor_window_on(
        conn: &Connection,
        query: &str,
        window: &ListingWindow,
        limit: usize,
    ) -> rusqlite::Result<Vec<Artist>> {
        let needle = query.to_lowercase();
        let keyset = Self::artists_keyset(SortDirection::Ascending);
        let anchor = match window {
            ListingWindow::Start => None,
            ListingWindow::After(a) | ListingWindow::Before(a) => {
                Self::artist_anchor_values_on(conn, &a.id)?
            }
        };
        let (where_sql, params) = browse_keyset_clause(
            &keyset,
            "ar",
            anchor.as_deref(),
            window,
            limit,
            Some((
                ARTIST_HIT_SQL,
                vec![rusqlite::types::Value::Text(needle.clone())],
            )),
        );
        let inner_order = if matches!(window, ListingWindow::Before(_)) {
            keyset.reverse_order_by("ar")
        } else {
            keyset.order_by("ar")
        };
        let mut stmt = conn.prepare_cached(&format!(
            "WITH window AS (
                SELECT ar.name FROM artists ar
                WHERE {where_sql}
                ORDER BY {inner_order} LIMIT ?
             )
             SELECT w.name, a.title
             FROM window w
             LEFT JOIN albums a
               ON a.album_artist = w.name
              AND {ALBUM_HIT_SQL}
             ORDER BY w.name ASC, COALESCE(a.year, 0) DESC, a.title ASC"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?;
        let mut artists: Vec<Artist> = Vec::new();
        for row in rows {
            let (name, title) = row?;
            push_artist_row(&mut artists, name, title);
        }
        Ok(artists)
    }

    /// One identity-only key page of the hit-artist listing on an already-held
    /// connection.
    fn hit_artists_keys_page_on(
        conn: &Connection,
        query: &str,
        window: &ListingWindow,
        limit: usize,
    ) -> rusqlite::Result<Vec<String>> {
        let needle = query.to_lowercase();
        let keyset = Self::artists_keyset(SortDirection::Ascending);
        let anchor = match window {
            ListingWindow::Start => None,
            ListingWindow::After(a) | ListingWindow::Before(a) => {
                Self::artist_anchor_values_on(conn, &a.id)?
            }
        };
        let (where_sql, params) = browse_keyset_clause(
            &keyset,
            "ar",
            anchor.as_deref(),
            window,
            limit,
            Some((ARTIST_HIT_SQL, vec![rusqlite::types::Value::Text(needle)])),
        );
        let inner_order = if matches!(window, ListingWindow::Before(_)) {
            keyset.reverse_order_by("ar")
        } else {
            keyset.order_by("ar")
        };
        let mut stmt = conn.prepare_cached(&format!(
            "WITH window AS (
                SELECT ar.name FROM artists ar
                WHERE {where_sql}
                ORDER BY {inner_order} LIMIT ?
             )
             SELECT w.name FROM window w ORDER BY w.name ASC"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
            row.get::<_, String>(0)
        })?;
        rows.collect()
    }

    /// One keyset window of the artist-albums-in-genre drill-down on an
    /// already-held connection.
    fn artist_albums_in_genre_anchor_window_on(
        conn: &Connection,
        artist: &str,
        genre: &str,
        direction: SortDirection,
        window: &ListingWindow,
        limit: usize,
    ) -> rusqlite::Result<Vec<Album>> {
        let keyset = Self::genre_albums_keyset(direction);
        let ascending = matches!(direction, SortDirection::Ascending);
        let (year_order, title_order) = if ascending {
            ("DESC", "ASC")
        } else {
            ("ASC", "DESC")
        };
        let anchor = match window {
            ListingWindow::Start => None,
            ListingWindow::After(a) | ListingWindow::Before(a) => {
                Self::album_genre_anchor_values_on(conn, &a.id)?
            }
        };
        let genre_filter = format!("a.album_artist = ? AND {}", genre_membership_sql("a"));
        let (where_sql, params) = browse_keyset_clause(
            &keyset,
            "a",
            anchor.as_deref(),
            window,
            limit,
            Some((
                genre_filter.as_str(),
                vec![
                    rusqlite::types::Value::Text(artist.to_owned()),
                    rusqlite::types::Value::Text(genre.to_owned()),
                ],
            )),
        );
        let inner_order = if matches!(window, ListingWindow::Before(_)) {
            keyset.reverse_order_by("a")
        } else {
            keyset.order_by("a")
        };
        let mut stmt = conn.prepare_cached(&format!(
            "WITH window AS (
                SELECT a.title, a.year, a.genre FROM albums a
                WHERE {where_sql}
                ORDER BY {inner_order} LIMIT ?
             )
             SELECT w.title, w.year, w.genre, t.album_title_key, t.path, t.genre
             FROM window w
             LEFT JOIN tracks t
               ON t.album_artist_key = ?1
              AND t.album_title_key = w.title
             ORDER BY COALESCE(w.year, 0) {year_order}, w.title {title_order},
                      COALESCE(t.track_number, 0) ASC, t.path ASC"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })?;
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
                let mut album = Album {
                    title,
                    artist: artist.to_owned(),
                    tracks: Vec::new(),
                    year: year.and_then(|y| u32::try_from(y).ok()),
                    genre: album_genre,
                };
                if let (Some(path), Some(stored_genre)) = (path, stored_genre)
                    && genre_contains(&stored_genre, genre)
                {
                    album.tracks.push(TrackId(path));
                }
                albums.push(album);
            }
        }
        Ok(albums)
    }

    /// One identity-only key page of the artist-albums-in-genre drill-down on
    /// an already-held connection.
    fn artist_albums_in_genre_keys_page_on(
        conn: &Connection,
        artist: &str,
        genre: &str,
        direction: SortDirection,
        window: &ListingWindow,
        limit: usize,
    ) -> rusqlite::Result<Vec<String>> {
        let keyset = Self::genre_albums_keyset(direction);
        let ascending = matches!(direction, SortDirection::Ascending);
        let (year_order, title_order) = if ascending {
            ("DESC", "ASC")
        } else {
            ("ASC", "DESC")
        };
        let anchor = match window {
            ListingWindow::Start => None,
            ListingWindow::After(a) | ListingWindow::Before(a) => {
                Self::album_genre_anchor_values_on(conn, &a.id)?
            }
        };
        let genre_filter = format!("a.album_artist = ? AND {}", genre_membership_sql("a"));
        let (where_sql, params) = browse_keyset_clause(
            &keyset,
            "a",
            anchor.as_deref(),
            window,
            limit,
            Some((
                genre_filter.as_str(),
                vec![
                    rusqlite::types::Value::Text(artist.to_owned()),
                    rusqlite::types::Value::Text(genre.to_owned()),
                ],
            )),
        );
        let inner_order = if matches!(window, ListingWindow::Before(_)) {
            keyset.reverse_order_by("a")
        } else {
            keyset.order_by("a")
        };
        let mut stmt = conn.prepare_cached(&format!(
            "WITH window AS (
                SELECT a.title, a.year FROM albums a
                WHERE {where_sql}
                ORDER BY {inner_order} LIMIT ?
             )
             SELECT w.title FROM window w
             ORDER BY COALESCE(w.year, 0) {year_order}, w.title {title_order}"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
            row.get::<_, String>(0)
        })?;
        rows.map(|row| row.map(|title| riff_persistence::store::album_anchor_id(artist, &title)))
            .collect()
    }

    /// Total artists for [`Self::artists_anchor_window_on`] semantics on an
    /// already-held connection. A Listing Page calls this instead of
    /// `LibraryQueryStore::artists_count`, which would take the
    /// non-reentrant connection lock a second time.
    fn artists_count_on(conn: &Connection) -> rusqlite::Result<usize> {
        conn.query_row("SELECT COUNT(*) FROM artists", [], |row| {
            row.get::<_, i64>(0)
        })
        .map(count_usize)
    }

    /// Total albums for [`Self::albums_anchor_window_on`] semantics on an
    /// already-held connection. A Listing Page calls this instead of
    /// `LibraryQueryStore::albums_count`, which would take the
    /// non-reentrant connection lock a second time.
    fn albums_count_on(conn: &Connection) -> rusqlite::Result<usize> {
        conn.query_row("SELECT COUNT(*) FROM albums", [], |row| {
            row.get::<_, i64>(0)
        })
        .map(count_usize)
    }

    /// Total genre entries for [`Self::genres_listing_on`] semantics on an
    /// already-held connection. A Listing Page calls this instead of
    /// `LibraryQueryStore::genres_count`, which would take the
    /// non-reentrant connection lock a second time.
    fn genre_counts_on(conn: &Connection) -> rusqlite::Result<Vec<GenreCount>> {
        let mut stmt = conn.prepare_cached("SELECT genre, tracks FROM track_genre_counts")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        sorted_genre_counts(rows)
    }

    /// The Genres root's entries in the listing order for `direction`: the
    /// entries split in Rust (exactly like `genre_counts`), and the direction
    /// reversal is a Rust reorder of the pre-window entries.
    fn genres_listing_on(
        conn: &Connection,
        direction: SortDirection,
    ) -> rusqlite::Result<Vec<GenreCount>> {
        let mut entries = Self::genre_counts_on(conn)?;
        match direction {
            SortDirection::Ascending => {}
            SortDirection::Descending => entries.reverse(),
        }
        Ok(entries)
    }

    /// One keyset window of the Genres root over its materialized listing.
    fn genres_anchor_window_on(
        entries: &[GenreCount],
        window: &ListingWindow,
        limit: usize,
    ) -> Vec<GenreCount> {
        anchor_window_over(entries, window, limit, |entry| entry.genre.clone())
    }

    /// One identity-only key page of the Genres root over its materialized
    /// listing.
    fn genres_keys_page_on(
        entries: &[GenreCount],
        window: &ListingWindow,
        limit: usize,
    ) -> Vec<String> {
        Self::genres_anchor_window_on(entries, window, limit)
            .into_iter()
            .map(|entry| entry.genre)
            .collect()
    }

    /// Total artists within `genre` for [`Self::artists_in_genre_anchor_window_on`]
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

    /// A genre's artists in the listing order for `direction`: the
    /// genre-scoped (artist, album) membership splits in Rust like
    /// `artists_in_genre`, and the direction reversal is a Rust reorder of
    /// the name-ascending list.
    fn artists_in_genre_listing_on(
        conn: &Connection,
        genre: &str,
        direction: SortDirection,
    ) -> rusqlite::Result<Vec<Artist>> {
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
            .map(|name| Artist {
                albums: keys_by_artist.remove(&name).unwrap_or_default(),
                name,
            })
            .collect())
    }

    /// One keyset window of a genre's artists over its materialized listing.
    fn artists_in_genre_anchor_window_on(
        artists: &[Artist],
        window: &ListingWindow,
        limit: usize,
    ) -> Vec<Artist> {
        anchor_window_over(artists, window, limit, |artist| artist.name.clone())
    }

    /// One identity-only key page of a genre's artists over its materialized
    /// listing.
    fn artists_in_genre_keys_page_on(
        artists: &[Artist],
        window: &ListingWindow,
        limit: usize,
    ) -> Vec<String> {
        Self::artists_in_genre_anchor_window_on(artists, window, limit)
            .into_iter()
            .map(|artist| artist.name)
            .collect()
    }

    /// Total albums within `artist` and `genre` for
    /// [`Self::artist_albums_in_genre_anchor_window_on`] semantics on an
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
                            window_x, window_y, window_width, window_height, window_maximized,
                            left_tool_order, left_tool_active, left_tool_open, properties_open,
                            right_tool_active, fidelity_pass_after_scan, load_profile,
                            language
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
                            left_tool_order: row
                                .get::<_, Option<String>>(21)?
                                .unwrap_or_else(|| DEFAULT_LEFT_TOOL_ORDER.to_owned()),
                            left_tool_active: row
                                .get::<_, Option<String>>(22)?
                                .unwrap_or_else(|| DEFAULT_LEFT_TOOL_ACTIVE.to_owned()),
                            left_tool_open: row.get::<_, Option<i64>>(23)?.unwrap_or(1) != 0,
                            properties_open: row.get::<_, Option<i64>>(24)?.unwrap_or(0) != 0,
                            right_tool_active: row
                                .get::<_, Option<String>>(25)?
                                .unwrap_or_else(|| DEFAULT_RIGHT_TOOL_ACTIVE.to_owned()),
                            fidelity_pass_after_scan: row.get::<_, i64>(26)? != 0,
                            load_profile: row.get(27)?,
                            language: row.get::<_, Option<String>>(28)?.unwrap_or_default(),
                        })
                    },
                )
            })
            .map_err(|e| op_error("failed to load settings", e))?;

        let library_path_records = self.with_connection(|conn| {
            let mut records = load_library_path_records(conn)?;
            backfill_orphan_library_paths(conn, &mut records)?;
            Ok(records)
        })?;
        // The active (non-forgotten) raw last-mount paths in registration
        // order: the legacy view stays in sync with the records.
        let library_paths: Vec<PathBuf> = library_path_records
            .iter()
            .filter(|record| !record.forgotten)
            .map(|record| record.last_mount_path.clone())
            .collect();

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
            library_path_records,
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
                         window_maximized = ?21,
                         left_tool_order = ?22, left_tool_active = ?23,
                         left_tool_open = ?24, properties_open = ?25,
                         right_tool_active = ?26,
                         fidelity_pass_after_scan = ?27,
                         load_profile = ?28,
                         language = ?29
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
                        scalars.left_tool_order.as_str(),
                        scalars.left_tool_active.as_str(),
                        i64::from(scalars.left_tool_open),
                        i64::from(scalars.properties_open),
                        scalars.right_tool_active.as_str(),
                        i64::from(scalars.fidelity_pass_after_scan),
                        scalars.load_profile,
                        scalars.language.as_str(),
                    ],
                )
                .map(|_| ())
            },
        )
    }

    /// Replace the library-path list in one small durable transaction, as
    /// Local Library Path records. A path that already has a record keeps its
    /// id, label, kind, identity, policy, and last-seen facts; a new path
    /// becomes a Local record with the platform default policy. Records for
    /// paths no longer in the list are deleted; the legacy `library_paths`
    /// table stays in sync with the active records.
    fn save_library_paths(&mut self, paths: &[std::path::PathBuf]) -> Result<(), StoreError> {
        self.mutate(
            SessionGeneration::None,
            |_| false,
            "failed to save library paths",
            |conn| {
                let old = load_library_path_records(conn)?;
                let mut records = Vec::with_capacity(paths.len());
                for path in paths {
                    if let Some(existing) =
                        old.iter().find(|record| &record.last_mount_path == path)
                    {
                        let mut record = existing.clone();
                        record.forgotten = false;
                        records.push(record);
                    } else {
                        let mut record = LibraryPathRecord::local(path.clone());
                        record.path_policy = platform_default_policy();
                        records.push(record);
                    }
                }
                let prepared = Self::prepare_library_path_records(&old, &records);
                Self::write_library_path_records_in_tx(conn, &old, &prepared)?;
                Ok(())
            },
        )
    }

    /// Replace the whole Library Path record list in one small durable
    /// transaction. Missing ids are filled deterministically, the legacy
    /// `library_paths` table is rewritten from the active (non-forgotten)
    /// records in registration order, and Track keys under any root whose
    /// record path, policy, or forgotten state changed are recomputed.
    fn save_library_path_records(
        &mut self,
        records: &[LibraryPathRecord],
    ) -> Result<(), StoreError> {
        self.mutate(
            SessionGeneration::None,
            |_| false,
            "failed to save library path records",
            |conn| {
                let old = load_library_path_records(conn)?;
                let prepared = Self::prepare_library_path_records(&old, records);
                Self::write_library_path_records_in_tx(conn, &old, &prepared)?;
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

/// The stored sort values of one anchor row of the flat listing, read by its
/// path. The keyset comparison is derived from these so it mirrors the
/// order's `ORDER BY` exactly rather than guessing from a decoded row.
#[derive(Debug, Clone)]
struct TrackAnchorValues {
    path: String,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    duration_nanos: Option<i64>,
}

/// One flat-listing order's keyset descriptor: the sort expression beside the
/// unique `path` tiebreak, whether the order runs ascending, and the two
/// `ORDER BY` clauses (the listing's own and its exact reversal for a
/// `before` window's nearest-`limit` selection).
struct FlatKeyset {
    /// The primary sort expression, or `None` for the pure path orders.
    key_expr: Option<&'static str>,
    /// Whether the order runs ascending (both the key and the path tiebreak).
    ascending: bool,
    /// The listing's own `ORDER BY`.
    order_by: &'static str,
    /// The exact reversal of `order_by` — the `ORDER BY` a `before` window
    /// uses to take the nearest `limit` rows before the anchor.
    reverse_order_by: &'static str,
}

impl FlatKeyset {
    fn of(order: TrackListOrder) -> Self {
        match order {
            TrackListOrder::PathAsc => Self {
                key_expr: None,
                ascending: true,
                order_by: "path ASC",
                reverse_order_by: "path DESC",
            },
            TrackListOrder::PathDesc => Self {
                key_expr: None,
                ascending: false,
                order_by: "path DESC",
                reverse_order_by: "path ASC",
            },
            TrackListOrder::TitleAsc => Self {
                key_expr: Some("title COLLATE NOCASE"),
                ascending: true,
                order_by: "title COLLATE NOCASE ASC, path ASC",
                reverse_order_by: "title COLLATE NOCASE DESC, path DESC",
            },
            TrackListOrder::TitleDesc => Self {
                key_expr: Some("title COLLATE NOCASE"),
                ascending: false,
                order_by: "title COLLATE NOCASE DESC, path DESC",
                reverse_order_by: "title COLLATE NOCASE ASC, path ASC",
            },
            TrackListOrder::ArtistAsc => Self {
                key_expr: Some("artist COLLATE NOCASE"),
                ascending: true,
                order_by: "artist COLLATE NOCASE ASC, path ASC",
                reverse_order_by: "artist COLLATE NOCASE DESC, path DESC",
            },
            TrackListOrder::ArtistDesc => Self {
                key_expr: Some("artist COLLATE NOCASE"),
                ascending: false,
                order_by: "artist COLLATE NOCASE DESC, path DESC",
                reverse_order_by: "artist COLLATE NOCASE ASC, path ASC",
            },
            TrackListOrder::AlbumAsc => Self {
                key_expr: Some("album COLLATE NOCASE"),
                ascending: true,
                order_by: "album COLLATE NOCASE ASC, path ASC",
                reverse_order_by: "album COLLATE NOCASE DESC, path DESC",
            },
            TrackListOrder::AlbumDesc => Self {
                key_expr: Some("album COLLATE NOCASE"),
                ascending: false,
                order_by: "album COLLATE NOCASE DESC, path DESC",
                reverse_order_by: "album COLLATE NOCASE ASC, path ASC",
            },
            TrackListOrder::DurationAsc => Self {
                key_expr: Some("duration_nanos"),
                ascending: true,
                order_by: "duration_nanos ASC, path ASC",
                reverse_order_by: "duration_nanos DESC, path DESC",
            },
            TrackListOrder::DurationDesc => Self {
                key_expr: Some("duration_nanos"),
                ascending: false,
                order_by: "duration_nanos DESC, path DESC",
                reverse_order_by: "duration_nanos ASC, path ASC",
            },
        }
    }

    /// The anchor value for this order's primary key, if the order has one.
    fn key_value(&self, anchor: &TrackAnchorValues) -> Option<rusqlite::types::Value> {
        use rusqlite::types::Value;
        match self.key_expr? {
            "title COLLATE NOCASE" => Some(anchor.title.clone().map_or(Value::Null, Value::Text)),
            "artist COLLATE NOCASE" => Some(anchor.artist.clone().map_or(Value::Null, Value::Text)),
            "album COLLATE NOCASE" => Some(anchor.album.clone().map_or(Value::Null, Value::Text)),
            "duration_nanos" => Some(anchor.duration_nanos.map_or(Value::Null, Value::Integer)),
            other => unreachable!("unknown flat keyset expression {other}"),
        }
    }
}

/// The inner subquery selection of a `before` **key page**: the order's sort
/// key column beside `path`, so the outer `ORDER BY` can re-order the nearest
/// `limit` rows into listing order. The outer query returns `path` alone, so
/// no Track row is ever decoded.
fn keyset_key_page_selection(keyset: &FlatKeyset) -> String {
    match keyset.key_expr {
        Some(key_expr) => format!("{key_expr}, path"),
        None => "path".to_owned(),
    }
}

/// One sort key of a browse or hit listing.
#[derive(Debug, Clone, Copy)]
enum BrowseSortKey {
    /// A plain NOT NULL column of the listing's base table.
    Column(&'static str),
    /// The album's coalesced release year (`COALESCE(year, 0)`), never NULL.
    CoalescedYear,
}

impl BrowseSortKey {
    /// The SQL expression for `alias`'s column.
    fn expr(self, alias: &str) -> String {
        match self {
            Self::Column(column) => format!("{alias}.{column}"),
            Self::CoalescedYear => format!("COALESCE({alias}.year, 0)"),
        }
    }
}

/// The keyset order of a browse or hit listing: a lexicographic list of NOT
/// NULL sort columns whose last column is the unique identity tiebreak. It
/// mirrors the listing's existing `ORDER BY` exactly (the alias-prefixed
/// expressions and their directions), so the anchor comparison cannot drift
/// from the window's ordering.
struct BrowseKeyset {
    columns: Vec<(BrowseSortKey, bool)>,
}

impl BrowseKeyset {
    /// The listing's own `ORDER BY` over `alias`.
    fn order_by(&self, alias: &str) -> String {
        self.columns
            .iter()
            .map(|(key, ascending)| {
                format!(
                    "{} {}",
                    key.expr(alias),
                    if *ascending { "ASC" } else { "DESC" }
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The exact reversal of [`Self::order_by`]: the `ORDER BY` a `before`
    /// window uses to take the nearest `limit` rows before the anchor.
    fn reverse_order_by(&self, alias: &str) -> String {
        self.columns
            .iter()
            .map(|(key, ascending)| {
                format!(
                    "{} {}",
                    key.expr(alias),
                    if *ascending { "DESC" } else { "ASC" }
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The nested lexicographic comparison selecting the rows strictly after
    /// (or before) the anchor tuple in the listing order. Every sort column is
    /// NOT NULL, so the comparison is a plain `=` chain and a strict `>`/`<`
    /// on each column advances past every tie on the identity tiebreak.
    fn predicate(
        &self,
        anchor: &[rusqlite::types::Value],
        alias: &str,
        before: bool,
    ) -> (String, Vec<rusqlite::types::Value>) {
        use rusqlite::types::Value;
        fn build(
            columns: &[(BrowseSortKey, bool)],
            anchor: &[Value],
            alias: &str,
            before: bool,
            index: usize,
            params: &mut Vec<Value>,
        ) -> String {
            use std::fmt::Write as _;
            let Some((key, ascending)) = columns.get(index) else {
                return String::new();
            };
            let expr = key.expr(alias);
            let op = if *ascending ^ before { ">" } else { "<" };
            let value = anchor[index].clone();
            // Placeholder order in the SQL text: strict comparison, then (if
            // there is a next column) equality, then the nested comparison.
            let mut clause = format!("({expr} {op} ?");
            params.push(value.clone());
            if index + 1 < columns.len() {
                params.push(value);
                let inner = build(columns, anchor, alias, before, index + 1, params);
                let _ = write!(clause, " OR ({expr} = ? AND {inner})");
            }
            clause.push(')');
            clause
        }
        let mut params: Vec<Value> = Vec::new();
        let predicate = build(&self.columns, anchor, alias, before, 0, &mut params);
        (predicate, params)
    }
}

/// One browse/hit listing's keyset clause: the `WHERE`-ready predicate (the
/// listing's own filter AND the keyset comparison), its bound values in
/// placeholder order, and the two `ORDER BY` clauses (the listing's own and
/// its exact reversal). `anchor` is the anchor row's stored sort values in
/// the keyset's column order, or `None` for a listing-start window.
fn browse_keyset_clause(
    keyset: &BrowseKeyset,
    alias: &str,
    anchor: Option<&[rusqlite::types::Value]>,
    window: &ListingWindow,
    limit: usize,
    filter: Option<(&str, Vec<rusqlite::types::Value>)>,
) -> (String, Vec<rusqlite::types::Value>) {
    use rusqlite::types::Value;
    let before = matches!(window, ListingWindow::Before(_));
    let (keyset_sql, keyset_params) = match anchor {
        None => ("1 = 1".to_owned(), Vec::new()),
        Some(anchor) => keyset.predicate(anchor, alias, before),
    };
    let (where_sql, mut params) = match filter {
        Some((filter_sql, filter_params)) => {
            let mut combined = filter_params;
            combined.extend(keyset_params);
            (format!("({filter_sql}) AND ({keyset_sql})"), combined)
        }
        None => (keyset_sql, keyset_params),
    };
    params.push(Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));
    (where_sql, params)
}

/// Build one flat-listing keyset statement and its bound parameters.
///
/// The anchor row's **stored** sort values drive the comparison, so it
/// mirrors the order's `ORDER BY` exactly: a SQLite row-value comparison
/// `(key, path) > (?k, ?p)` is NULL-safe and places NULLs first ascending /
/// last descending, matching `ORDER BY` (the duration `NULL` and a missing
/// title/artist/album), and its strict inequality advances past every tie on
/// the path tiebreak. `after` takes the rows after the anchor in listing
/// order; `before` takes the nearest `limit` rows before the anchor by
/// selecting in the reversed order and re-ordering the result back into
/// listing order.
///
/// `keys_only` selects the tiebreak identities (`path`) alone — a key page,
/// never a decoded row.
pub fn flat_keyset_sql(
    conn: &Connection,
    order: TrackListOrder,
    window: &ListingWindow,
    limit: usize,
    keys_only: bool,
) -> rusqlite::Result<(String, Vec<rusqlite::types::Value>)> {
    keyset_sql(conn, order, window, limit, keys_only, None)
}

/// Returns the keyset **source** (the `tracks` table, or a `UNION ALL`
/// subquery for the descending-travel non-NULL branch), the keyset `WHERE`
/// predicate for a plain source (empty for a union source), and the source's
/// bound values in placeholder order. The anchor's own stored key value picks
/// the predicate shape: the common non-NULL anchor in ascending travel is a
/// single index range (`key >= ? AND (key > ? OR path > ?)`), the descending
/// travel pairs a non-NULL range with the NULL tail through `UNION ALL` (so
/// both branches keep the index range), and a NULL anchor walks the NULL
/// group (no range is possible there).
fn keyset_source(
    keyset: &FlatKeyset,
    anchor: Option<&TrackAnchorValues>,
    before: bool,
    keys_only: bool,
    filter: Option<(&str, Vec<rusqlite::types::Value>)>,
) -> (String, String, Vec<rusqlite::types::Value>) {
    use rusqlite::types::Value;

    let union_selection = if keys_only {
        keyset_key_page_selection(keyset)
    } else {
        TRACK_COLUMNS.to_owned()
    };
    let (filter_sql, filter_params) = match filter {
        Some((filter_sql, filter_params)) => (filter_sql.to_owned(), filter_params),
        None => (String::new(), Vec::new()),
    };
    let with_filter = |clause: &str| -> String {
        if filter_sql.is_empty() {
            clause.to_owned()
        } else if clause.is_empty() {
            format!("({filter_sql})")
        } else {
            format!("({filter_sql}) AND ({clause})")
        }
    };
    // The filter is spliced into the keyset source: once for a plain branch,
    // once per `UNION ALL` arm for the descending branch. A numbered filter
    // (the Rule compiler's `?1..?N`) references the same numbers in both
    // arms and binds once; a positional filter (the search predicate's `?`)
    // consumes its value in each arm and binds once per arm.
    let numbered = filter_sql.contains("?1");

    let (union, predicate, mut params): (Option<String>, String, Vec<Value>) = match anchor {
        None => (None, with_filter("1 = 1"), Vec::new()),
        Some(anchor) => {
            let path = Value::Text(anchor.path.clone());
            match keyset.key_expr {
                None => {
                    let op = if keyset.ascending ^ before { ">" } else { "<" };
                    (None, with_filter(&format!("path {op} ?")), vec![path])
                }
                Some(key_expr) => {
                    let key = keyset
                        .key_value(anchor)
                        .expect("a keyed order yields its anchor value");
                    let travelling_ascending = keyset.ascending ^ before;
                    let anchor_null = matches!(key, Value::Null);
                    match (travelling_ascending, anchor_null) {
                        // Ascending travel, non-NULL anchor: NULLs sort
                        // before every non-NULL row, so every row after
                        // the anchor has a non-NULL key at or after it —
                        // the `>=` term is the range seek.
                        (true, false) => (
                            None,
                            with_filter(&format!(
                                "{key_expr} >= ? AND ({key_expr} > ? OR path > ?)"
                            )),
                            vec![key.clone(), key, path],
                        ),
                        // Ascending travel, NULL anchor: the rest of the
                        // NULL group (path > the anchor) followed by every
                        // non-NULL row. No range is possible here.
                        (true, true) => (
                            None,
                            with_filter(&format!("({key_expr} IS NOT NULL OR path > ?)")),
                            vec![path],
                        ),
                        // Descending travel, non-NULL anchor: every
                        // non-NULL row with a smaller key, or the same key
                        // with a smaller path — plus every NULL-key row,
                        // which sorts last in descending order. The range
                        // and the NULL tail are two `SEARCH` branches
                        // joined by `UNION ALL`.
                        (false, false) => {
                            let arm = with_filter(&format!(
                                "{key_expr} <= ? AND ({key_expr} < ? OR path < ?)"
                            ));
                            let tail = with_filter(&format!("{key_expr} IS NULL"));
                            let mut arm_params: Vec<Value> = Vec::new();
                            arm_params.extend(filter_params.iter().cloned());
                            arm_params.push(key.clone());
                            arm_params.push(key);
                            arm_params.push(path.clone());
                            if !numbered {
                                arm_params.extend(filter_params.iter().cloned());
                            }
                            (
                                Some(format!(
                                    "(SELECT {union_selection} FROM tracks WHERE {arm} \
                                         UNION ALL \
                                         SELECT {union_selection} FROM tracks WHERE {tail})"
                                )),
                                String::new(),
                                arm_params,
                            )
                        }
                        // Descending travel, NULL anchor: the NULL group
                        // rows with a smaller path; the non-NULL rows sort
                        // before the anchor and are excluded.
                        (false, true) => (
                            None,
                            with_filter(&format!("({key_expr} IS NULL AND path < ?)")),
                            vec![path],
                        ),
                    }
                }
            }
        }
    };
    // The plain branches carry the filter's placeholders inside their own
    // predicate, which follows the filter in the SQL text; the union branch
    // already bound the filter once per arm.
    if union.is_none() {
        params.splice(0..0, filter_params.iter().cloned());
    }

    let source = union.unwrap_or_else(|| "tracks".to_owned());
    (source, predicate, params)
}

/// Build one keyset statement over `tracks` with an optional extra filter
/// predicate applied **before** the keyset window: `filter` is a `WHERE`-ready
/// boolean expression (parenthesised as a whole) plus the values it binds, in
/// placeholder order. The keyset comparison, the ORDER BY, the `before`
/// reverse-limit-then-listing-order wrap, and the selection (`TRACK_COLUMNS`
/// or just `path` for a key page) are the same one house every Track listing
/// uses — the order descriptor and the comparison live here and nowhere else,
/// so the flat, search and Custom Smart Playlist listings cannot drift.
///
/// The filter's placeholders precede the keyset's in the SQL text and in the
/// returned parameter vector, and the limit is bound last.
fn keyset_sql(
    conn: &Connection,
    order: TrackListOrder,
    window: &ListingWindow,
    limit: usize,
    keys_only: bool,
    filter: Option<(&str, Vec<rusqlite::types::Value>)>,
) -> rusqlite::Result<(String, Vec<rusqlite::types::Value>)> {
    use rusqlite::types::Value;

    let keyset = FlatKeyset::of(order);
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let selection = if keys_only {
        "path".to_owned()
    } else {
        TRACK_COLUMNS.to_owned()
    };

    let anchor = match window {
        ListingWindow::Start => None,
        ListingWindow::After(anchor) | ListingWindow::Before(anchor) => conn
            .prepare_cached(
                "SELECT path, title, artist, album, duration_nanos FROM tracks WHERE path = ?1",
            )?
            .query_row([&anchor.id], |row| {
                Ok(TrackAnchorValues {
                    path: row.get(0)?,
                    title: row.get(1)?,
                    artist: row.get(2)?,
                    album: row.get(3)?,
                    duration_nanos: row.get(4)?,
                })
            })
            .optional()?,
    };

    // The comparison predicate: rows after (or before) the anchor row in the
    // listing order. `before` reverses the operator so the selection is the
    // rows before the anchor, then re-orders the result into listing order.
    //
    // The predicate is chosen from the anchor's own stored key value (see
    // [`keyset_source`]): a SQLite range seek is built from a simple
    // `key <op> ?` term, so the old single NULL-aware expression could never
    // become a range and planned as `SCAN tracks USING COVERING INDEX`.
    let before = matches!(window, ListingWindow::Before(_));
    let (source, where_clause, mut params) =
        keyset_source(&keyset, anchor.as_ref(), before, keys_only, filter);
    let union_selection = if keys_only {
        keyset_key_page_selection(&keyset)
    } else {
        TRACK_COLUMNS.to_owned()
    };
    params.push(Value::Integer(limit));

    let where_sql = if where_clause.is_empty() {
        String::new()
    } else {
        format!(" WHERE {where_clause}")
    };

    // A key page always selects the sort key beside `path` in the inner
    // query (its `ORDER BY` names the key column), and the outer `SELECT`
    // narrows the result to `path` alone.
    let sql = if before {
        let inner = if keys_only {
            keyset_key_page_selection(&keyset)
        } else {
            selection.clone()
        };
        let outer = if keys_only {
            "path".to_owned()
        } else {
            "*".to_owned()
        };
        format!(
            "SELECT {outer} FROM (SELECT {inner} FROM {source}{where_sql} \
             ORDER BY {} LIMIT ?) ORDER BY {}",
            keyset.reverse_order_by, keyset.order_by
        )
    } else if keys_only {
        format!(
            "SELECT path FROM (SELECT {union_selection} FROM {source}{where_sql} \
             ORDER BY {} LIMIT ?)",
            keyset.order_by
        )
    } else {
        format!(
            "SELECT {selection} FROM {source}{where_sql} ORDER BY {} LIMIT ?",
            keyset.order_by
        )
    };

    Ok((sql, params))
}

#[cfg(test)]
mod path_key_rewrite_tests {
    use super::{RootMembership, rewrite_path_keys_in_tx};
    use riff_persistence::path_identity::PathIdentityPolicy;
    use rusqlite::Connection;

    const CASE_INSENSITIVE: PathIdentityPolicy = PathIdentityPolicy {
        case_insensitive: true,
        unicode_normalizing: false,
    };

    fn miniature_tracks() -> Connection {
        let conn = Connection::open_in_memory().expect("an in-memory sqlite");
        conn.execute_batch(
            "CREATE TABLE tracks (rowid INTEGER PRIMARY KEY, path TEXT, path_key TEXT);",
        )
        .expect("the miniature schema");
        conn.execute_batch(
            "INSERT INTO tracks (rowid, path, path_key) VALUES
                (1, 'M:/Music/A.flac', 'm:/music/a.flac'),
                (2, 'M:/Music/B.flac', 'm:/music/b.flac'),
                (3, 'M:/Music/C.flac', 'M:/Music/C.flac'),
                (4, 'M:/Other/D.flac', 'M:/Other/D.flac');",
        )
        .expect("miniature rows");
        conn
    }

    #[test]
    fn rewrite_counts_only_changed_rows_and_skips_unchanged_keys() {
        let conn = miniature_tracks();
        let changed = rewrite_path_keys_in_tx(
            &conn,
            "SELECT rowid, path, path_key FROM tracks ORDER BY rowid",
            (),
            |_| CASE_INSENSITIVE,
        )
        .expect("rewrite runs");
        assert_eq!(changed, 2, "only the two unfolded keys differed");
        let key: String = conn
            .query_row("SELECT path_key FROM tracks WHERE rowid = 3", [], |row| {
                row.get(0)
            })
            .expect("row 3 reads");
        assert_eq!(key, "m:/music/c.flac");
        let again = rewrite_path_keys_in_tx(
            &conn,
            "SELECT rowid, path, path_key FROM tracks ORDER BY rowid",
            (),
            |_| CASE_INSENSITIVE,
        )
        .expect("second rewrite runs");
        assert_eq!(again, 0, "unchanged keys are skipped");
    }

    #[test]
    fn rewrite_with_membership_selection_touches_only_the_root() {
        let conn = miniature_tracks();
        let membership = RootMembership::for_policy("m:/music", CASE_INSENSITIVE);
        let changed = rewrite_path_keys_in_tx(
            &conn,
            &format!(
                "SELECT rowid, path, path_key FROM tracks WHERE {}",
                RootMembership::SQL
            ),
            membership.params(),
            |_| PathIdentityPolicy::DEFAULT,
        )
        .expect("scoped rewrite runs");
        assert_eq!(changed, 2, "the two rows under the root whose key changed");
        let other: String = conn
            .query_row("SELECT path_key FROM tracks WHERE rowid = 4", [], |row| {
                row.get(0)
            })
            .expect("row 4 reads");
        assert_eq!(other, "M:/Other/D.flac", "outside the root is untouched");
    }

    #[test]
    fn membership_params_follow_the_policy() {
        let exact = RootMembership::for_policy("M:/Music", PathIdentityPolicy::DEFAULT);
        assert_eq!(exact.root_key(), "M:/Music");
        let folded = RootMembership::for_policy("M:/Music", CASE_INSENSITIVE);
        assert_eq!(folded.root_key(), "m:/music");
        assert!(folded.params()[1] >= folded.root_key());
        assert!(folded.root_key() < folded.params()[2]);
    }
}
