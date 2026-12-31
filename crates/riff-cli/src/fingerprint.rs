//! The `fingerprint` noun: run and clear acoustic fingerprinting.
//!
//! `fingerprint run` runs the library-wide Fingerprint Pass, or a pass inside
//! one Library Path when `--root` is given, and retries the scope's
//! unreadable tracks when `--retry-failed` is given. `fingerprint clear`
//! deletes the stored fingerprints under one Library Path and reclaims disk.
//!
//! Both verbs submit their command to the Fingerprint service and wait for
//! the settled report. The pass report is always printed: a pass that
//! reported failed tracks or was cancelled still prints its counts and then
//! exits 1. A clear that failed reports `error: <message>` on stderr and
//! exits 1 without a stdout report. Progress goes to stderr only when stderr
//! is a terminal, never to stdout.
//!
//! The Library Path argument is matched against the registered records the
//! same way every `path` verb matches one: exact path first, then canonical
//! equality. A pass or a clear names an active record; a clear also accepts a
//! forgotten one, whose stored rows may still be cleared.

use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::Subcommand;
use riff_backend::app::MutexExt;
use riff_backend::app::fingerprint_pass::FingerprintPassReport;
use riff_backend::app::fingerprint_pass::FingerprintPhase;
use riff_backend::app::fingerprint_service::{
    ClearReport, FingerprintCommand as FingerprintPassCommand,
};
use riff_backend::app::store::LibraryPathRecord;
use riff_backend::composition::AppRuntime;

use crate::command::{Command, StorePathResolver, store_path};
use crate::output::{CliError, CommandResult, Report, Table};
use crate::path::{match_active_record, match_record};
use crate::poll::{poll_until, poll_with_progress};
use crate::session::with_runtime;

/// How long one Fingerprint Pass may run before the command gives up waiting.
const PASS_BUDGET: Duration = Duration::from_hours(1);

/// How long one per-path clear may run before the command gives up waiting.
const CLEAR_BUDGET: Duration = Duration::from_hours(1);

/// The `fingerprint` noun's verbs.
#[derive(Debug, Subcommand)]
pub enum FingerprintCommand {
    /// Run the Fingerprint Pass: the whole library, or one Library Path when
    /// `--root` is given.
    Run {
        /// Analyze only the tracks under this registered Library Path.
        #[arg(long, value_name = "PATH")]
        root: Option<PathBuf>,
        /// Decode only the scope's unreadable tracks again.
        #[arg(long)]
        retry_failed: bool,
    },
    /// Clear the stored fingerprints under one Library Path.
    Clear {
        /// The registered Library Path whose analysis is cleared.
        root: PathBuf,
    },
}

/// Run one `fingerprint` verb.
pub fn run(
    command: &FingerprintCommand,
    global: &Command,
    resolve: StorePathResolver,
) -> CommandResult {
    let store_path = store_path(global, resolve)?;
    match command {
        FingerprintCommand::Run { root, retry_failed } => with_runtime(&store_path, |runtime| {
            run_pass(runtime, root.as_deref(), *retry_failed)
        }),
        FingerprintCommand::Clear { root } => {
            with_runtime(&store_path, |runtime| run_clear(runtime, root))
        }
    }
}

/// `fingerprint run [--root <PATH>] [--retry-failed]`: run one Fingerprint
/// Pass.
fn run_pass(runtime: &mut AppRuntime, root: Option<&Path>, retry_failed: bool) -> CommandResult {
    let scope = match root {
        Some(arg) => Some(active_root(runtime, arg)?),
        None => None,
    };

    // Mirrors the GUI's Duplicates pass: a plain pass is the whole-library
    // command, and a scoped pass or a retry uses the scoped command.
    let command = if scope.is_none() && !retry_failed {
        FingerprintPassCommand::RunPass
    } else {
        FingerprintPassCommand::RunPassScoped {
            scope,
            retry_failed,
        }
    };
    runtime.fingerprints.submit(command);

    let report = poll_with_progress(
        PASS_BUDGET,
        || {
            let (done, total) = runtime.fingerprints.poll_progress();
            (total > 0).then(|| {
                let phase = match runtime.fingerprints.poll_phase() {
                    FingerprintPhase::Fingerprinting => "fingerprinting",
                    FingerprintPhase::Matching => "matching",
                };
                format!("fingerprint: {phase} {done}/{total}")
            })
        },
        || runtime.fingerprints.poll(),
    )
    .ok_or_else(|| CliError::new("timed out waiting for the Fingerprint Pass to finish"))?;
    Ok(pass_report(&report))
}

/// `fingerprint clear <ROOT>`: clear one Library Path's stored analysis.
fn run_clear(runtime: &mut AppRuntime, root: &Path) -> CommandResult {
    let stored = registered_root(runtime, root)?;
    runtime
        .fingerprints
        .submit(FingerprintPassCommand::ClearAnalysis { root: stored });
    let report = poll_until(CLEAR_BUDGET, || runtime.fingerprints.poll_clear())
        .ok_or_else(|| CliError::new("timed out waiting for the fingerprint clear to finish"))?;
    if let Some(error) = report.error {
        return Err(CliError::new(error));
    }
    Ok(clear_report(&report))
}

/// The stored path of the active Library Path record `arg` names.
fn active_root(runtime: &mut AppRuntime, arg: &Path) -> Result<PathBuf, CliError> {
    let library = runtime.library.lock_or_recover();
    let records = library.library_paths.records();
    match_active_record(records, arg)
        .map(|record| record.last_mount_path.clone())
        .ok_or_else(|| CliError::new(format!("no active Library Path matches {}", arg.display())))
}

/// The stored path of the Library Path record `arg` names, active or
/// forgotten.
fn registered_root(runtime: &mut AppRuntime, arg: &Path) -> Result<PathBuf, CliError> {
    let library = runtime.library.lock_or_recover();
    let records: &[LibraryPathRecord] = library.library_paths.records();
    match_record(records, arg)
        .map(|record| record.last_mount_path.clone())
        .ok_or_else(|| CliError::new(format!("no Library Path matches {}", arg.display())))
}

/// One settled pass report: the human lines and the JSON document.
///
/// A report that carries failed tracks or a cancellation is marked failed:
/// the process prints it and exits 1.
fn pass_report(report: &FingerprintPassReport) -> Report {
    let json = serde_json::json!({
        "fingerprinted": report.fingerprinted,
        "ready": report.ready,
        "too_short": report.too_short,
        "unreadable": report.unreadable,
        "skipped": report.skipped,
        "match_pending": report.match_pending,
        "matched": report.matched,
        "edges_committed": report.edges_committed,
        "failed": report.failed,
        "first_failure": report.first_failure,
        "cancelled": report.cancelled,
    });

    let mut table = Table::new();
    table.push("Fingerprinted", report.fingerprinted.to_string());
    table.push("Ready", report.ready.to_string());
    table.push("Too short", report.too_short.to_string());
    table.push("Unreadable", report.unreadable.to_string());
    table.push("Skipped", report.skipped.to_string());
    table.push("Match pending", report.match_pending.to_string());
    table.push("Matched", report.matched.to_string());
    table.push("Edges committed", report.edges_committed.to_string());
    table.push("Failed", report.failed.to_string());
    if let Some(failure) = &report.first_failure {
        table.push("First failure", failure.clone());
    }
    table.push("Cancelled", report.cancelled.to_string());

    let output = Report::new(table.lines(), json);
    if report.failed > 0 || report.cancelled {
        output.failed()
    } else {
        output
    }
}

/// One settled clear report: the human lines and the JSON document.
fn clear_report(report: &ClearReport) -> Report {
    let json = serde_json::json!({
        "root": report.root.display().to_string(),
        "removed_tracks": report.removed_tracks,
        "bytes_reclaimed": report.bytes_reclaimed,
        "vacuum_batches": report.vacuum_batches,
    });

    let mut table = Table::new();
    table.push("Root", report.root.display().to_string());
    table.push("Removed tracks", report.removed_tracks.to_string());
    table.push("Bytes reclaimed", report.bytes_reclaimed.to_string());
    table.push("Vacuum batches", report.vacuum_batches.to_string());

    Report::new(table.lines(), json)
}
