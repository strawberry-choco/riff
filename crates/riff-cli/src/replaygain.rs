//! The `replaygain` noun: run `ReplayGain` passes.
//!
//! `replaygain track` measures one track's own pair, `replaygain album`
//! measures an album's members — per-track values by default, the album
//! aggregate with `--aggregate` — and `replaygain library` runs the
//! library-wide pass over the values the flags enable.
//!
//! Every verb submits its command to the `ReplayGain` Pass service and waits
//! for the settled report. The report is always printed: a pass that
//! reported failed tracks or was cancelled still prints its counts and then
//! exits 1. Progress goes to stderr only when stderr is a terminal, never to
//! stdout.
//!
//! A track id is validated before the pass is submitted, so an unknown id
//! fails the command with a clear message rather than as a failed track. An
//! album is submitted as named: an album that is no longer in the library
//! settles as a failed pass (`Album is no longer in the library`), which
//! prints the report and exits 1.

use std::time::Duration;

use clap::Subcommand;
use riff_backend::app::replaygain_pass::{PassCommand, PassReport};
use riff_backend::composition::AppRuntime;
use riff_backend::domain::TrackId;

use crate::command::{Command, StorePathResolver, store_path};
use crate::output::{CliError, CommandResult, Report, Table};
use crate::poll::poll_with_progress;
use crate::session::with_runtime;

/// How long one `ReplayGain` pass may run before the command gives up waiting.
///
/// A library-wide pass measures every eligible track, so the budget is
/// generous; it exists only so a worker that never settles fails the command
/// instead of hanging the process.
const PASS_BUDGET: Duration = Duration::from_hours(1);

/// The `replaygain` noun's verbs.
#[derive(Debug, Subcommand)]
pub enum ReplaygainCommand {
    /// Measure one track's track values and write them.
    Track {
        /// The track id: the track's full file path.
        track_id: String,
    },
    /// Measure an album's members: per-track values by default, the album
    /// aggregate with `--aggregate`.
    Album {
        /// The album artist.
        album_artist: String,
        /// The album title.
        album_title: String,
        /// Measure the album aggregate and write the album pair to every
        /// member instead of each member's own pair.
        #[arg(long)]
        aggregate: bool,
    },
    /// Run the library-wide pass over the values the flags enable.
    Library {
        /// Write each measured track's own pair.
        #[arg(long)]
        track_values: bool,
        /// Write each affected album's aggregate to its tracks.
        #[arg(long)]
        album_values: bool,
        /// Measure every track, including the ones already measured.
        #[arg(long)]
        force: bool,
    },
}

/// Run one `replaygain` verb.
pub fn run(
    command: &ReplaygainCommand,
    global: &Command,
    resolve: StorePathResolver,
) -> CommandResult {
    let store_path = store_path(global, resolve)?;
    match command {
        ReplaygainCommand::Track { track_id } => {
            with_runtime(&store_path, |runtime| run_track(runtime, track_id))
        }
        ReplaygainCommand::Album {
            album_artist,
            album_title,
            aggregate,
        } => with_runtime(&store_path, |runtime| {
            run_album(runtime, album_artist, album_title, *aggregate)
        }),
        ReplaygainCommand::Library {
            track_values,
            album_values,
            force,
        } => with_runtime(&store_path, |runtime| {
            run_library(runtime, *track_values, *album_values, *force)
        }),
    }
}

/// `replaygain track <TRACK_ID>`: measure one track's track values.
fn run_track(runtime: &mut AppRuntime, track_id: &str) -> CommandResult {
    let id = TrackId(track_id.to_string());
    if runtime.session_views.selected_track(&id).is_none() {
        return Err(CliError::new(format!("no track matches {track_id}")));
    }
    run_pass(runtime, PassCommand::Track(id))
}

/// `replaygain album <ALBUM_ARTIST> <ALBUM_TITLE> [--aggregate]`: measure an
/// album's members.
fn run_album(
    runtime: &mut AppRuntime,
    album_artist: &str,
    album_title: &str,
    aggregate: bool,
) -> CommandResult {
    let command = if aggregate {
        PassCommand::AlbumAggregate {
            album_artist: album_artist.to_string(),
            album_title: album_title.to_string(),
        }
    } else {
        PassCommand::AlbumTracks {
            album_artist: album_artist.to_string(),
            album_title: album_title.to_string(),
        }
    };
    run_pass(runtime, command)
}

/// `replaygain library [--track-values] [--album-values] [--force]`: run the
/// library-wide pass.
fn run_library(
    runtime: &mut AppRuntime,
    track_values: bool,
    album_values: bool,
    force: bool,
) -> CommandResult {
    // The pass service agrees with the Settings gate: a pass that writes
    // neither value kind is not a pass, so the command refuses to start one
    // rather than settle an empty pass as a success.
    if !track_values && !album_values {
        return Err(CliError::new(
            "replaygain library needs --track-values and/or --album-values: \
             a pass that writes nothing is not a pass",
        ));
    }
    run_pass(
        runtime,
        PassCommand::LibraryWide {
            track_values,
            album_values,
            force,
        },
    )
}

/// Submit one pass command and wait for its settled report.
fn run_pass(runtime: &mut AppRuntime, command: PassCommand) -> CommandResult {
    runtime.passes.submit(command);
    let report = poll_with_progress(
        PASS_BUDGET,
        || {
            let (done, total) = runtime.passes.poll_progress();
            (total > 0).then(|| format!("replaygain: {done}/{total} tracks"))
        },
        || runtime.passes.poll(),
    )
    .ok_or_else(|| CliError::new("timed out waiting for the ReplayGain pass to finish"))?;
    Ok(pass_report(&report))
}

/// One settled pass report: the human lines and the JSON document.
///
/// A report that carries failed tracks or a cancellation is marked failed:
/// the process prints it and exits 1.
fn pass_report(report: &PassReport) -> Report {
    let json = serde_json::json!({
        "measured": report.measured,
        "skipped": report.skipped,
        "failed": report.failed,
        "first_failure": report.first_failure,
        "cancelled": report.cancelled,
    });

    let mut table = Table::new();
    table.push("Measured", report.measured.to_string());
    table.push("Skipped", report.skipped.to_string());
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
