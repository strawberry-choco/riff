//! The `tag` noun: write descriptive tags for one track.
//!
//! The edit goes to the Tag Edit worker, which writes the file's tags first
//! and only then commits the Application Store. That order is the product's:
//! the file is the authority the store follows, so a failed file write never
//! leaves the store claiming a change that never reached the file.
//!
//! The CLI submits the edit and waits for the worker's outcome, so one
//! command leaves both halves — the file and the store — in the same state.

use std::time::Duration;

use clap::Subcommand;
use riff_backend::app::tag_edit_service::{TagEditOutcome, TagEditRequest};
use riff_backend::app::traits::{ReplayGainTags, TagEdit};
use riff_backend::composition::AppRuntime;
use riff_backend::domain::TrackId;

use crate::cli::command::{Command, store_path};
use crate::cli::messages;
use crate::cli::output::{CliError, CommandResult, Report, Table};
use crate::cli::poll::poll_until;
use crate::cli::session::with_runtime;

/// How long one tag edit may run before the command gives up waiting.
///
/// A tag edit is one file write and one small transaction, so it settles in
/// milliseconds; the budget is generous only so a worker that never settles
/// fails the command instead of hanging the process.
const TAG_BUDGET: Duration = Duration::from_secs(300);

/// The `tag` noun's verbs.
#[derive(Debug, Subcommand)]
pub enum TagCommand {
    /// Write descriptive tags for one track.
    ///
    /// The edit writes the file's tags first and then commits the Application
    /// Store, so the store follows the file. A field that is not named is
    /// left untouched; an edit that names no field at all is refused.
    Set {
        /// The track id: the track's full file path.
        #[arg(value_name = "TRACK_ID")]
        track_id: String,
        /// The title tag.
        #[arg(long, value_name = "TEXT")]
        title: Option<String>,
        /// The artist tag.
        #[arg(long, value_name = "TEXT")]
        artist: Option<String>,
        /// The album tag.
        #[arg(long, value_name = "TEXT")]
        album: Option<String>,
        /// The album artist tag.
        #[arg(long = "album-artist", value_name = "TEXT")]
        album_artist: Option<String>,
        /// The track number.
        #[arg(long = "track-number", value_name = "N")]
        track_number: Option<u32>,
        /// The disc number.
        #[arg(long = "disc-number", value_name = "N")]
        disc_number: Option<u32>,
        /// The genre tag.
        #[arg(long, value_name = "TEXT")]
        genre: Option<String>,
        /// The release year.
        #[arg(long, value_name = "YEAR")]
        year: Option<u32>,
        /// The composer tag.
        #[arg(long, value_name = "TEXT")]
        composer: Option<String>,
        /// The comment tag.
        #[arg(long, value_name = "TEXT")]
        comment: Option<String>,
    },
}

/// Run one `tag` verb.
pub fn run(command: &TagCommand, global: &Command) -> CommandResult {
    let store_path = store_path(global)?;
    match command {
        TagCommand::Set {
            track_id,
            title,
            artist,
            album,
            album_artist,
            track_number,
            disc_number,
            genre,
            year,
            composer,
            comment,
        } => {
            let edit = TagEdit {
                title: title.clone(),
                artist: artist.clone(),
                album: album.clone(),
                album_artist: album_artist.clone(),
                track_number: *track_number,
                disc_number: *disc_number,
                genre: genre.clone(),
                year: *year,
                composer: composer.clone(),
                comment: comment.clone(),
            };
            with_runtime(&store_path, |runtime| set(runtime, track_id, &edit))
        }
    }
}

/// `tag set <TRACK_ID> [--title ...]`: write the named fields to one track.
fn set(runtime: &mut AppRuntime, track_id: &str, edit: &TagEdit) -> CommandResult {
    let fields = named_fields(edit);
    if fields.is_empty() {
        return Err(CliError::new(
            "no tag field was named: pass at least one of --title, --artist, --album, \
             --album-artist, --track-number, --disc-number, --genre, --year, --composer, \
             --comment",
        ));
    }

    let id = TrackId(track_id.to_string());
    let track = runtime
        .session_views
        .selected_track(&id)
        .ok_or_else(|| CliError::new(format!("no track matches {track_id}")))?;

    runtime.tag_edits.submit(TagEditRequest {
        track_id: id,
        path: track.file_path,
        edit: edit.clone(),
        replaygain: ReplayGainTags::default(),
    });

    let outcome = poll_until(TAG_BUDGET, || runtime.tag_edits.poll())
        .ok_or_else(|| CliError::new("timed out waiting for the tag edit to finish"))?;

    match outcome {
        TagEditOutcome::Saved => {
            let json = serde_json::json!({
                "saved": true,
                "track_id": track_id,
                "fields": fields,
            });
            let mut table = Table::new();
            table.push("Saved", track_id);
            table.push("Fields", fields.join(", "));
            Ok(Report::new(table.lines(), json))
        }
        TagEditOutcome::Failed { message } => Err(CliError::new(messages::render(&message).text)),
    }
}

/// The names of the fields an edit carries, in the order the readout lists
/// them.
fn named_fields(edit: &TagEdit) -> Vec<&'static str> {
    let mut fields = Vec::new();
    if edit.title.is_some() {
        fields.push("title");
    }
    if edit.artist.is_some() {
        fields.push("artist");
    }
    if edit.album.is_some() {
        fields.push("album");
    }
    if edit.album_artist.is_some() {
        fields.push("album_artist");
    }
    if edit.track_number.is_some() {
        fields.push("track_number");
    }
    if edit.disc_number.is_some() {
        fields.push("disc_number");
    }
    if edit.genre.is_some() {
        fields.push("genre");
    }
    if edit.year.is_some() {
        fields.push("year");
    }
    if edit.composer.is_some() {
        fields.push("composer");
    }
    if edit.comment.is_some() {
        fields.push("comment");
    }
    fields
}
