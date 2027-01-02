//! The `fidelity` noun: run the Fidelity Pass and inspect one track.
//!
//! `fidelity track` analyzes one track, `fidelity library` runs the
//! library-wide pass (honoring `--force`), and `fidelity inspect` asks the
//! inspect service for one track's spectrogram grid and loudness histogram.
//!
//! The pass verbs submit their command to the Fidelity Pass service and wait
//! for the settled report; a report that carries failed tracks or a
//! cancellation still prints its counts and then exits 1. Progress goes to
//! stderr only when stderr is a terminal, never to stdout.
//!
//! `fidelity inspect` prints the spectrogram's dimensions, its duration and
//! its maximum frequency plus the loudness histogram — never the raw image
//! grid, which is a bounded pixel matrix that belongs to the UI pane, not to
//! a one-shot report. A track id is validated before any command is
//! submitted, so an unknown id fails the command with a clear message.

use std::time::Duration;

use clap::Subcommand;
use riff_backend::app::fidelity_pass::{FidelityCommand as FidelityPassCommand, FidelityReport};
use riff_backend::app::traits::TrackInspection;
use riff_backend::composition::AppRuntime;
use riff_backend::domain::TrackId;

use crate::command::{Command, StorePathResolver, store_path};
use crate::messages;
use crate::output::{CliError, CommandResult, Report, Table};
use crate::poll::{poll_until, poll_with_progress};
use crate::session::with_runtime;

/// How long one Fidelity Pass may run before the command gives up waiting.
const PASS_BUDGET: Duration = Duration::from_hours(1);

/// How long one track inspection may take before the command gives up
/// waiting. Inspection decodes one file and runs one STFT, so it settles in
/// well under a second; the budget is generous only so a worker that never
/// settles fails the command instead of hanging the process.
const INSPECT_BUDGET: Duration = Duration::from_secs(300);

/// The `fidelity` noun's verbs.
#[derive(Debug, Subcommand)]
pub enum FidelityCommand {
    /// Analyze one track and write its Fidelity Passport row.
    Track {
        /// The track id: the track's full file path.
        track_id: String,
    },
    /// Analyze the whole library, skipping fresh tracks unless `--force`.
    Library {
        /// Analyze every track, including the ones whose row is still fresh.
        #[arg(long)]
        force: bool,
    },
    /// Inspect one track: the spectrogram dimensions and the loudness
    /// histogram, never the raw image grid.
    Inspect {
        /// The track id: the track's full file path.
        track_id: String,
    },
}

/// Run one `fidelity` verb.
pub fn run(
    command: &FidelityCommand,
    global: &Command,
    resolve: StorePathResolver,
) -> CommandResult {
    let store_path = store_path(global, resolve)?;
    match command {
        FidelityCommand::Track { track_id } => {
            with_runtime(&store_path, |runtime| run_track(runtime, track_id))
        }
        FidelityCommand::Library { force } => {
            with_runtime(&store_path, |runtime| run_library(runtime, *force))
        }
        FidelityCommand::Inspect { track_id } => {
            with_runtime(&store_path, |runtime| run_inspect(runtime, track_id))
        }
    }
}

/// `fidelity track <TRACK_ID>`: analyze one track.
fn run_track(runtime: &mut AppRuntime, track_id: &str) -> CommandResult {
    let id = known_track(runtime, track_id)?;
    run_pass(runtime, FidelityPassCommand::Track(id))
}

/// `fidelity library [--force]`: analyze the whole library, honoring the
/// persisted deep verification preference at submit time.
fn run_library(runtime: &mut AppRuntime, force: bool) -> CommandResult {
    let deep_verify = runtime
        .settings
        .load_settings()
        .is_ok_and(|settings| settings.scalars.fidelity_deep_verify);
    run_pass(
        runtime,
        FidelityPassCommand::LibraryWide { force, deep_verify },
    )
}

/// The track id, after checking it names a track in the library.
fn known_track(runtime: &mut AppRuntime, track_id: &str) -> Result<TrackId, CliError> {
    let id = TrackId(track_id.to_string());
    if runtime.session_views.selected_track(&id).is_none() {
        return Err(CliError::new(format!("no track matches {track_id}")));
    }
    Ok(id)
}

/// Submit one pass command and wait for its settled report.
fn run_pass(runtime: &mut AppRuntime, command: FidelityPassCommand) -> CommandResult {
    runtime.fidelity.submit(command);
    let report = poll_with_progress(
        PASS_BUDGET,
        || {
            let (done, total) = runtime.fidelity.poll_progress();
            (total > 0).then(|| format!("fidelity: {done}/{total} tracks"))
        },
        || runtime.fidelity.poll(),
    )
    .ok_or_else(|| CliError::new("timed out waiting for the Fidelity Pass to finish"))?;
    Ok(pass_report(&report))
}

/// One settled pass report: the human lines and the JSON document.
///
/// A report that carries failed tracks or a cancellation is marked failed:
/// the process prints it and exits 1.
fn pass_report(report: &FidelityReport) -> Report {
    let json = serde_json::json!({
        "library_wide": report.library_wide,
        "analyzed": report.analyzed,
        "skipped": report.skipped,
        "failed": report.failed,
        "flagged": report.flagged,
        "deep_analyzed": report.deep_analyzed,
        "deep_skipped": report.deep_skipped,
        "deep_failed": report.deep_failed,
        "first_failure": report.first_failure,
        "cancelled": report.cancelled,
    });

    let mut table = Table::new();
    table.push("Analyzed", report.analyzed.to_string());
    table.push("Skipped", report.skipped.to_string());
    table.push("Failed", report.failed.to_string());
    table.push("Flagged", report.flagged.to_string());
    table.push("Deep analyzed", report.deep_analyzed.to_string());
    table.push("Deep skipped", report.deep_skipped.to_string());
    table.push("Deep failed", report.deep_failed.to_string());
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

/// `fidelity inspect <TRACK_ID>`: one track's spectrogram summary and
/// loudness histogram.
fn run_inspect(runtime: &mut AppRuntime, track_id: &str) -> CommandResult {
    let id = known_track(runtime, track_id)?;
    runtime.fidelity_inspect.inspect(id.clone());

    // The inspect service keeps only the latest request, so a result for any
    // other track is not this command's answer: keep waiting for ours.
    let settled = poll_until(INSPECT_BUDGET, || {
        runtime
            .fidelity_inspect
            .poll()
            .filter(|result| result.track_id == id)
    })
    .ok_or_else(|| CliError::new("timed out waiting for the Fidelity inspection to finish"))?;

    let inspection = settled
        .result
        .map_err(|error| CliError::new(messages::render(&error.to_detail()).text))?;
    Ok(inspect_report(&inspection))
}

/// One inspection result: the human summary and the JSON document.
///
/// The spectrogram's raw grid is never printed: the report carries only its
/// dimensions, its duration and its maximum frequency, plus the histogram.
fn inspect_report(inspection: &TrackInspection) -> Report {
    let spectrogram = &inspection.spectrogram;
    let histogram = &inspection.loudness_histogram;

    let json = serde_json::json!({
        "track_id": inspection.track_id.0,
        "spectrogram": {
            "width": spectrogram.width,
            "height": spectrogram.height,
            "max_frequency_hz": spectrogram.max_frequency_hz,
            "duration_secs": spectrogram.duration_secs,
        },
        "loudness_histogram": histogram,
    });

    let mut table = Table::new();
    table.push("Track id", inspection.track_id.0.clone());
    table.push(
        "Spectrogram",
        format!("{} x {}", spectrogram.width, spectrogram.height),
    );
    table.push("Duration", format!("{:.2} s", spectrogram.duration_secs));
    table.push(
        "Max frequency",
        format!("{} Hz", spectrogram.max_frequency_hz),
    );
    table.push("Histogram", histogram_summary(histogram));

    Report::new(table.lines(), json)
}

/// The loudness histogram's summary: its bin count, its loudest bin and how
/// many samples fell in it.
///
/// The histogram has 0.5 LU bins from -60 to 0 LUFS; bin 0 holds everything
/// below -60 LUFS and the last bin the 0 LUFS end.
fn histogram_summary(histogram: &[u16]) -> String {
    let Some((loudest_bin, loudest_count)) = histogram
        .iter()
        .enumerate()
        .max_by_key(|(_, count)| **count)
    else {
        return "(empty)".to_string();
    };
    let loudest_lufs = -60.0 + f64::from(u32::try_from(loudest_bin).unwrap_or(0)) * 0.5;
    format!(
        "{} bins (0.5 LU, -60 to 0 LUFS), {loudest_count} samples in the loudest bin at {loudest_lufs:.1} LUFS",
        histogram.len()
    )
}
