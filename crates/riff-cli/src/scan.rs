//! The `scan` noun: run Library Scans to completion in one shot.
//!
//! `riff scan` takes the Library Paths to scan — or every active one when no
//! path is given — submits a manual scan for each, and waits until every
//! requested root has settled. Progress lines go to stderr only when stderr
//! is a terminal; the settled report goes to stdout.
//!
//! A scan that cannot land still reports: the per-root result carries the
//! failure reason, the whole report is printed, and the process exits 1.

use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::Duration;

use clap::Args;
use riff_backend::app::MutexExt;
use riff_backend::app::scan_service::ScanOutcome;
use riff_backend::app::state::LibraryStatus;
use riff_backend::app::store::LibraryPathRecord;
use riff_backend::composition::AppRuntime;

use crate::command::{Command, StorePathResolver, store_path};
use crate::output::{CliError, CommandResult, ListTable, Report, print_progress};
use crate::path::match_active_record;
use crate::poll::poll_until;
use crate::session::with_runtime;

/// How long a scan may run before the command gives up waiting.
///
/// A scan of a large collection is minutes of real work, so the budget is
/// generous; it exists only so a worker that never settles fails the
/// command instead of hanging the process.
const SCAN_BUDGET: Duration = Duration::from_hours(1);

/// The `scan` command's arguments.
#[derive(Debug, Args)]
pub struct ScanArgs {
    /// The Library Paths to scan. Omit to scan every active Library Path.
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,
}

/// Run one `scan` command.
pub fn run(args: &ScanArgs, global: &Command, resolve: StorePathResolver) -> CommandResult {
    let store_path = store_path(global, resolve)?;
    with_runtime(&store_path, |runtime| scan(runtime, &args.paths))
}

/// One requested root's settled result.
struct RootResult {
    /// The root that was scanned.
    path: PathBuf,
    /// Whether the root settled as `Complete`.
    complete: bool,
    /// The file count a completed scan discovered.
    files: Option<usize>,
    /// The failure reason a failed scan reported.
    error: Option<String>,
}

/// `scan`: resolve the roots, submit a manual scan for each, and wait until
/// every one settles.
fn scan(runtime: &mut AppRuntime, requested: &[PathBuf]) -> CommandResult {
    let roots = resolve_roots(runtime, requested)?;

    // Submit every root before polling: the service queues them, so one
    // wait covers the whole batch.
    for root in &roots {
        runtime.scans.request_manual(root.last_mount_path.clone());
    }

    let mut results: Vec<Option<RootResult>> = (0..roots.len()).map(|_| None).collect();
    let progress_is_visible = std::io::stderr().is_terminal();

    let settled = poll_until(SCAN_BUDGET, || {
        for outcome in runtime.scans.poll() {
            apply_outcome(runtime, &roots, &mut results, outcome, progress_is_visible);
        }
        results.iter().all(Option::is_some).then_some(())
    });
    if settled.is_none() {
        return Err(CliError::new(
            "timed out waiting for the Library Scan to finish",
        ));
    }

    let results: Vec<RootResult> = results.into_iter().flatten().collect();
    let failed = results.iter().any(|result| !result.complete);

    let json = serde_json::Value::Array(results.iter().map(result_json).collect());
    let mut table = ListTable::new(&["PATH", "STATUS", "DETAIL"]);
    for result in &results {
        let status = if result.complete {
            "complete"
        } else {
            "failed"
        };
        let detail = if result.complete {
            format!("{} files", result.files.unwrap_or(0))
        } else {
            result.error.clone().unwrap_or_default()
        };
        table.push(vec![
            result.path.display().to_string(),
            status.to_string(),
            detail,
        ]);
    }

    let report = Report::new(table.lines(), json);
    Ok(if failed { report.failed() } else { report })
}

/// Resolve the CLI arguments to the Library Path records to scan.
///
/// With no arguments every active (non-forgotten) record is scanned; with
/// arguments each one must name an active record, and an argument that
/// matches nothing fails the command before any scan starts.
fn resolve_roots(
    runtime: &mut AppRuntime,
    requested: &[PathBuf],
) -> Result<Vec<LibraryPathRecord>, CliError> {
    let library = runtime.library.lock_or_recover();
    let records = library.library_paths.records();

    if requested.is_empty() {
        let active: Vec<LibraryPathRecord> = records
            .iter()
            .filter(|record| !record.forgotten)
            .cloned()
            .collect();
        if active.is_empty() {
            return Err(CliError::new(
                "no Library Path is registered: add one with `riff path add <PATH>` first",
            ));
        }
        return Ok(active);
    }

    let mut roots: Vec<LibraryPathRecord> = Vec::with_capacity(requested.len());
    for arg in requested {
        let record = match_active_record(records, arg).ok_or_else(|| {
            CliError::new(format!("no active Library Path matches {}", arg.display()))
        })?;
        // The same root named twice is one scan: the service drops a
        // duplicate request anyway, and one settled result answers for both.
        if !roots.iter().any(|root| root.id == record.id) {
            roots.push(record.clone());
        }
    }
    Ok(roots)
}

/// Fold one scan outcome into the report and the session's readiness.
fn apply_outcome(
    runtime: &mut AppRuntime,
    roots: &[LibraryPathRecord],
    results: &mut [Option<RootResult>],
    outcome: ScanOutcome,
    progress_is_visible: bool,
) {
    let path = match &outcome {
        ScanOutcome::Progress { path, .. }
        | ScanOutcome::Complete { path, .. }
        | ScanOutcome::Failed { path, .. } => path.clone(),
    };
    // Outcomes for roots this command did not ask for — an automatic scan
    // started by the watcher, say — are reported but not part of the batch.
    let Some(index) = roots.iter().position(|root| root.last_mount_path == path) else {
        return;
    };

    let mut library = runtime.library.lock_or_recover();
    match outcome {
        ScanOutcome::Progress { files_found, .. } => {
            library
                .library_paths
                .report_readiness(&path, LibraryStatus::Scanning { files_found });
            drop(library);
            if progress_is_visible {
                print_progress(&format!("{}: {files_found} files", path.display()));
            }
        }
        ScanOutcome::Complete { total_files, .. } => {
            library
                .library_paths
                .report_readiness(&path, LibraryStatus::Scanned(total_files));
            drop(library);
            results[index] = Some(RootResult {
                path,
                complete: true,
                files: Some(total_files),
                error: None,
            });
        }
        ScanOutcome::Failed { reason, .. } => {
            library
                .library_paths
                .report_readiness(&path, LibraryStatus::Idle);
            drop(library);
            results[index] = Some(RootResult {
                path,
                complete: false,
                files: None,
                error: Some(reason),
            });
        }
    }
}

/// The JSON object for one settled root.
fn result_json(result: &RootResult) -> serde_json::Value {
    serde_json::json!({
        "path": result.path.display().to_string(),
        "status": if result.complete { "complete" } else { "failed" },
        "file_count": result.files,
        "error": result.error,
    })
}
