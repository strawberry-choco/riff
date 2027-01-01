//! The `path` noun: manage the Library Paths.
//!
//! Every command here runs on the full application runtime
//! ([`with_runtime`]). Two reasons, and both are load-bearing: the mutating
//! commands write through the runtime's settings and library-mutation
//! wiring, and `path list` reports watch state, readiness and availability —
//! session state that the launch hydration and the volume observer produce,
//! which a bare view session never computes.
//!
//! ## Matching a CLI path argument
//!
//! A Library Path argument is matched against the stored records by the
//! exact stored path first, then by canonicalised equality of both paths
//! ([`match_record`]). The module's own operations then receive the
//! record's stored path, never the argument as typed, so a differently
//! spelled argument still lands on the record it names.

use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Subcommand, ValueEnum};
use riff_backend::app::MutexExt;
use riff_backend::app::library_paths::{
    Availability, RelocationDraft, RelocationError, describe_relocation_collision,
};
use riff_backend::app::peel_verbatim_prefix;
use riff_backend::app::relocation_service::{RelocationOutcome, RelocationPreviewRequest};
use riff_backend::app::state::LibraryStatus;
use riff_backend::app::store::{LibraryPathKind, LibraryPathRecord, RelocationResult, WatchState};
use riff_backend::composition::AppRuntime;

use crate::command::{Command, StorePathResolver, ToggleArg, store_path};
use crate::output::{CliError, CommandResult, ListTable, Report, Table};
use crate::poll::poll_until;
use crate::session::with_runtime;

/// How long one relocation preview or confirmation may run before the
/// command gives up waiting.
const RELOCATION_BUDGET: Duration = Duration::from_secs(300);

/// The `path` noun's verbs.
#[derive(Debug, Subcommand)]
pub enum PathCommand {
    /// List every Library Path with its id, kind, watch state and readiness.
    List,
    /// Register a folder as a Library Path.
    Add {
        /// The folder to register.
        path: PathBuf,
        /// The Path Type to give the new record.
        #[arg(long, value_enum, value_name = "KIND")]
        kind: Option<KindArg>,
        /// Start following the folder.
        #[arg(long)]
        watch: bool,
    },
    /// Remove a Library Path and its catalogued rows. Requires --force.
    Remove {
        /// The Library Path to remove.
        path: PathBuf,
        /// Confirm the removal: this deletes the record and its catalogued
        /// rows. The files on disk are never touched.
        #[arg(long)]
        force: bool,
    },
    /// Forget a Library Path, keeping its catalogued rows.
    Forget {
        /// The Library Path to forget.
        path: PathBuf,
    },
    /// Restore a forgotten Library Path at a folder.
    Restore {
        /// The record id to restore.
        id: String,
        /// The folder to restore it at.
        path: PathBuf,
    },
    /// Change a Library Path's Path Type.
    Kind {
        /// The Library Path to configure.
        path: PathBuf,
        /// The Path Type to give it.
        #[arg(value_enum)]
        kind: KindArg,
    },
    /// Start or stop following one Library Path.
    Watch {
        /// The Library Path to configure.
        path: PathBuf,
        /// Whether to follow the folder.
        #[arg(value_enum)]
        state: ToggleArg,
    },
    /// Start or stop following every Library Path.
    WatchAll {
        /// Whether to follow every folder.
        #[arg(value_enum)]
        state: ToggleArg,
    },
    /// Set or clear a Network Library Path's identity.
    NetworkIdentity {
        /// The Library Path to configure.
        path: PathBuf,
        /// The identity to set. Omitted, or empty, clears it.
        identity: Option<String>,
    },
    /// Preview a Library Path relocation, and with --confirm apply it.
    Relocate {
        /// The Library Path record id to relocate.
        #[arg(value_name = "ID")]
        id: String,
        /// The candidate mount root the Library Path would move to.
        #[arg(value_name = "CANDIDATE")]
        candidate: PathBuf,
        /// Apply the relocation after the preview. Without it the command
        /// previews and changes nothing.
        #[arg(long)]
        confirm: bool,
    },
}

/// The Path Type spellings the CLI accepts.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum KindArg {
    /// Local disk.
    Local,
    /// Removable media.
    Removable,
    /// A mounted network share.
    Network,
}

impl KindArg {
    /// The Library Path kind this spelling names.
    fn kind(self) -> LibraryPathKind {
        match self {
            Self::Local => LibraryPathKind::Local,
            Self::Removable => LibraryPathKind::Removable,
            Self::Network => LibraryPathKind::Network,
        }
    }
}

/// Run one `path` verb.
pub fn run(command: &PathCommand, global: &Command, resolve: StorePathResolver) -> CommandResult {
    let store_path = store_path(global, resolve)?;
    with_runtime(&store_path, |runtime| match command {
        PathCommand::List => Ok(list(runtime)),
        PathCommand::Add { path, kind, watch } => {
            add(runtime, path, kind.map(KindArg::kind), *watch)
        }
        PathCommand::Remove { path, force } => remove(runtime, path, *force),
        PathCommand::Forget { path } => forget(runtime, path),
        PathCommand::Restore { id, path } => restore(runtime, id, path),
        PathCommand::Kind { path, kind } => set_kind(runtime, path, kind.kind()),
        PathCommand::Watch { path, state } => set_watch(runtime, path, state.enabled()),
        PathCommand::WatchAll { state } => Ok(set_watch_all(runtime, state.enabled())),
        PathCommand::NetworkIdentity { path, identity } => {
            set_network_identity(runtime, path, identity.as_deref())
        }
        PathCommand::Relocate {
            id,
            candidate,
            confirm,
        } => relocate(runtime, id, candidate, *confirm),
    })
}

/// Find the stored Library Path record a CLI path argument names.
///
/// The exact stored path wins first — a record whose stored path is
/// character-for-character the argument — and only then is a canonicalised
/// comparison tried, so a differently spelled argument still finds the
/// record it names.
#[must_use]
pub fn match_record<'a>(
    records: &'a [LibraryPathRecord],
    arg: &Path,
) -> Option<&'a LibraryPathRecord> {
    if let Some(record) = records.iter().find(|record| record.last_mount_path == arg) {
        return Some(record);
    }
    let canonical_arg = plain_canonical(arg)?;
    records.iter().find(|record| {
        plain_canonical(&record.last_mount_path).is_some_and(|record| record == canonical_arg)
    })
}

/// `path`'s canonical form in the plain spelling the store holds: the
/// canonicalize result with a convertible Windows verbatim prefix peeled
/// (`\\?\C:\...` becomes `C:\...`), so a stored plain path and a
/// canonicalized comparison agree. `None` when `path` does not resolve.
fn plain_canonical(path: &Path) -> Option<PathBuf> {
    let canonical = std::fs::canonicalize(path).ok()?;
    Some(PathBuf::from(peel_verbatim_prefix(
        &canonical.to_string_lossy(),
    )))
}

/// Find the active (non-forgotten) Library Path record a CLI path argument
/// names.
#[must_use]
pub fn match_active_record<'a>(
    records: &'a [LibraryPathRecord],
    arg: &Path,
) -> Option<&'a LibraryPathRecord> {
    match_record(records, arg).filter(|record| !record.forgotten)
}

/// The error a path-taking verb answers when no record matches.
fn no_such_path(arg: &Path) -> CliError {
    CliError::new(format!("no Library Path matches {}", arg.display()))
}

/// `path list`: every record's id, label, path, kind, watch state,
/// readiness, availability and forgotten flag.
fn list(runtime: &mut AppRuntime) -> Report {
    // Snapshot every row under the one library lock, then render outside it:
    // the lock is not held while the report is built.
    let rows: Vec<RecordRow> = {
        let library = runtime.library.lock_or_recover();
        library
            .library_paths
            .records()
            .iter()
            .map(|record| RecordRow::of(&library, record))
            .collect()
    };

    let json = serde_json::Value::Array(rows.iter().map(RecordRow::json).collect());

    let mut table = ListTable::new(&[
        "ID",
        "LABEL",
        "KIND",
        "WATCH",
        "STATUS",
        "AVAILABILITY",
        "FORGOTTEN",
        "PATH",
    ]);
    for row in &rows {
        let (watch, watch_detail) = row.watch_parts();
        let (status, status_detail) = row.status_parts();
        let availability = row.availability_parts();
        let mut status_cell = status.to_string();
        if let Some(detail) = status_detail {
            status_cell = format!("{status_cell} ({detail})");
        }
        let mut watch_cell = watch.to_string();
        if let Some(detail) = watch_detail {
            watch_cell = format!("{watch_cell} ({detail})");
        }
        table.push(vec![
            row.id.clone(),
            row.label.clone(),
            row.kind.as_str().to_string(),
            watch_cell,
            status_cell,
            availability.to_string(),
            row.forgotten.to_string(),
            row.path.display().to_string(),
        ]);
    }

    Report::new(table.lines(), json)
}

/// One Library Path row as `path list` reports it.
struct RecordRow {
    /// The record's stable id.
    id: String,
    /// The record's display label.
    label: String,
    /// The stored mount path.
    path: PathBuf,
    /// The Path Type.
    kind: LibraryPathKind,
    /// The Watch State.
    watch: WatchState,
    /// The Readiness.
    status: LibraryStatus,
    /// The Availability, `None` before the first volume snapshot.
    availability: Option<Availability>,
    /// Whether the record is forgotten.
    forgotten: bool,
    /// The configured volume identity value, when the record has one.
    identity: Option<String>,
}

impl RecordRow {
    /// Snapshot one record's session state — its watch state, readiness and
    /// availability — alongside its stored fields.
    fn of(library: &riff_backend::app::state::LibrarySession, record: &LibraryPathRecord) -> Self {
        let paths = &library.library_paths;
        Self {
            id: record.id.clone(),
            label: record.label.clone(),
            path: record.last_mount_path.clone(),
            kind: record.kind,
            watch: paths.watch_state(&record.last_mount_path),
            status: paths.readiness(&record.last_mount_path),
            availability: paths.availability(&record.last_mount_path),
            forgotten: record.forgotten,
            identity: record.identity_value.clone(),
        }
    }

    /// The JSON object for this row.
    fn json(&self) -> serde_json::Value {
        let (watch, watch_detail) = self.watch_parts();
        let (status, status_detail) = self.status_parts();
        serde_json::json!({
            "id": self.id,
            "label": self.label,
            "path": self.path.display().to_string(),
            "kind": self.kind.as_str(),
            "watch": watch,
            "watch_detail": watch_detail,
            "status": status,
            "status_detail": status_detail,
            "availability": self.availability_parts(),
            "forgotten": self.forgotten,
            "identity": self.identity,
        })
    }

    /// The watch state's stable spelling and its optional diagnostic.
    fn watch_parts(&self) -> (&'static str, Option<String>) {
        match &self.watch {
            WatchState::Disabled => ("disabled", None),
            WatchState::Enabled => ("enabled", None),
            WatchState::Warning(reason) => ("warning", Some(reason.clone())),
        }
    }

    /// The readiness's stable spelling and its optional diagnostic.
    fn status_parts(&self) -> (&'static str, Option<String>) {
        match &self.status {
            LibraryStatus::Idle => ("idle", None),
            LibraryStatus::Scanning { files_found } => {
                ("scanning", Some(format!("{files_found} files")))
            }
            LibraryStatus::Scanned(files) => ("scanned", Some(format!("{files} files"))),
            LibraryStatus::Unavailable => ("unavailable", None),
            LibraryStatus::Offline => ("offline", None),
            LibraryStatus::PendingRelocation { candidate } => {
                ("pending-relocation", Some(candidate.display().to_string()))
            }
            LibraryStatus::Conflict { detail } => ("conflict", Some(detail.clone())),
            LibraryStatus::Failed(reason) => ("failed", Some(reason.clone())),
        }
    }

    /// The availability's stable spelling.
    fn availability_parts(&self) -> &'static str {
        match &self.availability {
            None => "unknown",
            Some(Availability::Available { .. }) => "available",
            Some(Availability::Unavailable) => "unavailable",
            Some(Availability::RelocationPending { .. }) => "relocation-pending",
            Some(Availability::Conflict { .. }) => "conflict",
        }
    }
}

/// `path add <PATH> [--kind] [--watch]`.
///
/// The Library Path module registers the folder (it canonicalises the path),
/// then the requested kind and watch state are applied to the record it
/// created. Registering a folder that is already registered is a no-op, so
/// re-adding is idempotent.
fn add(
    runtime: &mut AppRuntime,
    path: &Path,
    kind: Option<LibraryPathKind>,
    watch: bool,
) -> CommandResult {
    let row = {
        let mut library = runtime.library.lock_or_recover();
        let settings = runtime.settings.as_mut();
        library.library_paths.register(path.to_path_buf(), settings);
        let stored = match_record(library.library_paths.records(), path)
            .cloned()
            .ok_or_else(|| no_such_path(path))?;
        if let Some(kind) = kind {
            library
                .library_paths
                .set_kind(&stored.last_mount_path, kind, settings);
        }
        if watch {
            library
                .library_paths
                .set_watch(&stored.last_mount_path, true, settings);
        }
        match_record(library.library_paths.records(), &stored.last_mount_path).map_or_else(
            || RecordRow::of(&library, &stored),
            |record| RecordRow::of(&library, record),
        )
    };

    Ok(one_record_report(&row, "Added"))
}

/// `path remove <PATH> --force`.
///
/// Without `--force` the command refuses before touching anything: a
/// destructive removal never happens by accident or by a typo.
fn remove(runtime: &mut AppRuntime, path: &Path, force: bool) -> CommandResult {
    if !force {
        return Err(CliError::new(format!(
            "refusing to remove {}: pass --force to remove the Library Path and its catalogued rows",
            path.display()
        )));
    }
    let row = {
        let mut library = runtime.library.lock_or_recover();
        let stored = match_record(library.library_paths.records(), path)
            .cloned()
            .ok_or_else(|| no_such_path(path))?;
        // Snapshot the row before the record leaves the session, so the
        // report still names the label and the watch state it had.
        let row = RecordRow::of(&library, &stored);
        library.library_paths.retire(
            &stored.last_mount_path,
            runtime.settings.as_mut(),
            runtime.library_mutations.as_mut(),
        );
        row
    };

    let json = serde_json::json!({
        "removed": row.json(),
    });
    Ok(Report::new(vec![format!("Removed {}", row.label)], json))
}

/// `path forget <PATH>`.
fn forget(runtime: &mut AppRuntime, path: &Path) -> CommandResult {
    let row = {
        let mut library = runtime.library.lock_or_recover();
        let stored = match_active_record(library.library_paths.records(), path)
            .cloned()
            .ok_or_else(|| no_such_path(path))?;
        if !library
            .library_paths
            .forget(&stored.last_mount_path, runtime.settings.as_mut())
        {
            return Err(no_such_path(path));
        }
        match_record(library.library_paths.records(), &stored.last_mount_path).map_or_else(
            || RecordRow::of(&library, &stored),
            |record| RecordRow::of(&library, record),
        )
    };

    Ok(one_record_report(&row, "Forgot"))
}

/// `path restore <ID> <PATH>`.
fn restore(runtime: &mut AppRuntime, id: &str, path: &Path) -> CommandResult {
    let row = {
        let mut library = runtime.library.lock_or_recover();
        if !library
            .library_paths
            .restore_forgotten(id, path, runtime.settings.as_mut())
        {
            return Err(CliError::new(format!(
                "no forgotten Library Path has id {id}"
            )));
        }
        let record = library
            .library_paths
            .records()
            .iter()
            .find(|record| record.id == id)
            .cloned()
            .ok_or_else(|| CliError::new(format!("no Library Path has id {id}")))?;
        RecordRow::of(&library, &record)
    };

    Ok(one_record_report(&row, "Restored"))
}

/// `path kind <PATH> <KIND>`.
fn set_kind(runtime: &mut AppRuntime, path: &Path, kind: LibraryPathKind) -> CommandResult {
    let row = {
        let mut library = runtime.library.lock_or_recover();
        let stored = match_active_record(library.library_paths.records(), path)
            .cloned()
            .ok_or_else(|| no_such_path(path))?;
        library
            .library_paths
            .set_kind(&stored.last_mount_path, kind, runtime.settings.as_mut());
        reload_row(&library, &stored)
    };

    Ok(one_record_report(&row, "Set kind of"))
}

/// `path watch <PATH> <on|off>`.
fn set_watch(runtime: &mut AppRuntime, path: &Path, watching: bool) -> CommandResult {
    let row = {
        let mut library = runtime.library.lock_or_recover();
        let stored = match_active_record(library.library_paths.records(), path)
            .cloned()
            .ok_or_else(|| no_such_path(path))?;
        library.library_paths.set_watch(
            &stored.last_mount_path,
            watching,
            runtime.settings.as_mut(),
        );
        reload_row(&library, &stored)
    };

    Ok(one_record_report(&row, "Set watch of"))
}

/// `path watch-all <on|off>`.
fn set_watch_all(runtime: &mut AppRuntime, watching: bool) -> Report {
    let rows: Vec<RecordRow> = {
        let mut library = runtime.library.lock_or_recover();
        library
            .library_paths
            .set_watching_for_all(watching, runtime.settings.as_mut());
        library
            .library_paths
            .records()
            .iter()
            .map(|record| RecordRow::of(&library, record))
            .collect()
    };

    let state = if watching { "on" } else { "off" };
    let json = serde_json::json!({
        "watch": state,
        "paths": rows.iter().map(RecordRow::json).collect::<Vec<_>>(),
    });
    let mut table = ListTable::new(&["ID", "LABEL", "WATCH", "PATH"]);
    for row in &rows {
        let (watch, _) = row.watch_parts();
        table.push(vec![
            row.id.clone(),
            row.label.clone(),
            watch.to_string(),
            row.path.display().to_string(),
        ]);
    }
    let mut lines = vec![format!("Watch {state} for every Library Path")];
    lines.extend(table.lines());
    Report::new(lines, json)
}

/// `path network-identity <PATH> [<IDENTITY>]`.
///
/// An absent or empty identity clears the configured value and returns the
/// record to path-only matching while keeping its kind `Network`.
fn set_network_identity(
    runtime: &mut AppRuntime,
    path: &Path,
    identity: Option<&str>,
) -> CommandResult {
    let row = {
        let mut library = runtime.library.lock_or_recover();
        let stored = match_active_record(library.library_paths.records(), path)
            .cloned()
            .ok_or_else(|| no_such_path(path))?;
        let identity = identity
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        library
            .library_paths
            .set_network_identity(&stored.last_mount_path, identity, runtime.settings.as_mut())
            .map_err(|error| CliError::new(error.to_string()))?;
        reload_row(&library, &stored)
    };

    Ok(one_record_report(&row, "Set network identity of"))
}

/// Re-read a record after a mutation and snapshot its session state, so the
/// report shows the state the mutation landed in.
fn reload_row(
    library: &riff_backend::app::state::LibrarySession,
    record: &LibraryPathRecord,
) -> RecordRow {
    match_record(library.library_paths.records(), &record.last_mount_path).map_or_else(
        || RecordRow::of(library, record),
        |stored| RecordRow::of(library, stored),
    )
}

/// A one-record report: the record's fields and session state in JSON, one
/// aligned line in human mode.
fn one_record_report(row: &RecordRow, verb: &str) -> Report {
    let line = format!("{verb} {} ({}) {}", row.label, row.id, row.path.display());
    Report::new(vec![line], row.json())
}

// --- relocation ------------------------------------------------------------

/// `path relocate <ID> <CANDIDATE> [--confirm]`: preview a Library Path
/// relocation, and with `--confirm` apply it.
///
/// The preview is read-only: it reports what a relocation would move and
/// what would block it, and the stored Library Path stays where it is. The
/// confirmation runs in the same process against the same in-memory draft,
/// so what was previewed is what is applied.
fn relocate(runtime: &mut AppRuntime, id: &str, candidate: &Path, confirm: bool) -> CommandResult {
    runtime
        .relocations
        .request_preview(RelocationPreviewRequest {
            library_path_id: id.to_string(),
            candidate: candidate.to_path_buf(),
        });

    let draft = poll_until(RELOCATION_BUDGET, || {
        runtime.relocations.poll().map(|outcome| match outcome {
            RelocationOutcome::PreviewReady { draft }
            | RelocationOutcome::Confirmed { draft, .. } => Ok(draft),
            RelocationOutcome::PreviewFailed { error, .. }
            | RelocationOutcome::ConfirmFailed { error, .. } => Err(error),
        })
    })
    .ok_or_else(|| CliError::new("timed out waiting for the relocation preview"))?
    .map_err(relocation_error)?;

    if !confirm {
        return Ok(preview_report(&draft));
    }

    // A confirmation never proceeds past a preview that cannot be applied:
    // the collisions first, then the concurrent-work gate.
    if !draft.preview.is_confirmable() {
        return Err(relocation_error(RelocationError::NotConfirmable {
            collisions: draft.preview.collisions.len(),
        }));
    }
    if let Some(reason) = runtime.relocations.block_reason(&draft) {
        return Err(CliError::new(reason));
    }

    // The confirmation validates against the session's pinned candidate, the
    // same session state the Settings pane's Locate action leaves behind.
    // Pinning is session state only: the stored Library Path and every
    // catalogued row still move only when the Store transaction commits.
    {
        let mut library = runtime.library.lock_or_recover();
        library.library_paths.set_relocation_candidate(
            &draft.library_path_id,
            draft.request.new_root.clone(),
            draft.candidate_identity.clone(),
        );
    }

    runtime.relocations.request_confirm(draft.clone());
    let result = poll_until(RELOCATION_BUDGET, || {
        runtime
            .relocations
            .poll()
            .and_then(|outcome| match outcome {
                RelocationOutcome::Confirmed { result, .. } => Some(Ok(result)),
                RelocationOutcome::ConfirmFailed { error, .. } => Some(Err(error)),
                RelocationOutcome::PreviewReady { .. }
                | RelocationOutcome::PreviewFailed { .. } => None,
            })
    })
    .ok_or_else(|| CliError::new("timed out waiting for the relocation confirmation"))?
    .map_err(relocation_error)?;

    Ok(confirmed_report(&draft, &result))
}

/// One relocation preview: the human lines and the JSON document.
fn preview_report(draft: &RelocationDraft) -> Report {
    let preview = &draft.preview;

    let json = serde_json::json!({
        "status": "previewed",
        "library_path_id": draft.library_path_id,
        "label": draft.label,
        "old_root": preview.old_root.display().to_string(),
        "new_root": preview.new_root.display().to_string(),
        "track_count": preview.track_count,
        "playlist_entry_count": preview.playlist_entry_count,
        "fingerprint_count": preview.fingerprint_count,
        "fidelity_count": preview.fidelity_count,
        "duplicate_edge_count": preview.duplicate_edge_count,
        "missing_files": preview.missing_files,
        "collisions": preview
            .collisions
            .iter()
            .map(describe_relocation_collision)
            .collect::<Vec<_>>(),
        "confirmable": preview.is_confirmable(),
    });

    let mut table = Table::new();
    table.push("Status", "previewed".to_string());
    table.push("Library path id", draft.library_path_id.clone());
    table.push("Label", draft.label.clone());
    table.push("Old root", preview.old_root.display().to_string());
    table.push("New root", preview.new_root.display().to_string());
    table.push("Tracks", preview.track_count.to_string());
    table.push("Playlist entries", preview.playlist_entry_count.to_string());
    table.push("Fingerprints", preview.fingerprint_count.to_string());
    table.push("Fidelity rows", preview.fidelity_count.to_string());
    table.push("Duplicate edges", preview.duplicate_edge_count.to_string());
    table.push("Missing files", preview.missing_files.to_string());
    table.push("Confirmable", preview.is_confirmable().to_string());
    for collision in &preview.collisions {
        table.push("Collision", describe_relocation_collision(collision));
    }

    Report::new(table.lines(), json)
}

/// One confirmed relocation: the human lines and the JSON document.
fn confirmed_report(draft: &RelocationDraft, result: &RelocationResult) -> Report {
    let json = serde_json::json!({
        "status": "confirmed",
        "library_path_id": draft.library_path_id,
        "label": draft.label,
        "old_root": draft.preview.old_root.display().to_string(),
        "new_root": draft.preview.new_root.display().to_string(),
        "tracks": result.tracks,
        "playlist_entries": result.playlist_entries,
        "fingerprints": result.fingerprints,
        "fidelity": result.fidelity,
        "duplicate_edges": result.duplicate_edges,
    });

    let mut table = Table::new();
    table.push("Status", "confirmed".to_string());
    table.push("Library path id", draft.library_path_id.clone());
    table.push("Label", draft.label.clone());
    table.push("Old root", draft.preview.old_root.display().to_string());
    table.push("New root", draft.preview.new_root.display().to_string());
    table.push("Tracks", result.tracks.to_string());
    table.push("Playlist entries", result.playlist_entries.to_string());
    table.push("Fingerprints", result.fingerprints.to_string());
    table.push("Fidelity rows", result.fidelity.to_string());
    table.push("Duplicate edges", result.duplicate_edges.to_string());

    Report::new(table.lines(), json)
}

/// A relocation failure, rendered as its own English sentence.
fn relocation_error(error: RelocationError) -> CliError {
    CliError::new(error.to_string())
}
