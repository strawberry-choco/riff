//! The `playlist` noun: manage the user playlists.
//!
//! `list` and `show` are reads, so they run on the lightweight view session.
//! Every write — create, rename, delete, add, remove, reorder — runs on the
//! full runtime, because a playlist mutation commits through the runtime's
//! store wiring and must be shut down cleanly on the way out.
//!
//! A playlist's entries are ordered Track ids. A track's identity is its full
//! file path, so every id-taking verb accepts the id a listing printed,
//! verbatim. Entries whose track is no longer in the Library stay listed and
//! are reported as invalid — dangling references are product behaviour, never
//! silently dropped.

use std::path::Path;

use clap::Subcommand;
use riff_backend::app::errors::StoreError;
use riff_backend::composition::AppRuntime;
use riff_backend::domain::{Playlist, PlaylistId, TrackId};

use crate::command::{Command, StorePathResolver, store_path};
use crate::messages;
use crate::names::judge_name;
use crate::output::{CliError, CommandResult, ListTable, Report};
use crate::session::{view_session, with_runtime};
use crate::track::{display_album, display_artist, display_title, epoch_seconds, track_json};

/// The `playlist` noun's verbs.
#[derive(Debug, Subcommand)]
pub enum PlaylistCommand {
    /// List every user playlist.
    List,
    /// Show one playlist's ordered entries, with their validity and metadata.
    Show {
        /// The playlist id.
        #[arg(value_name = "ID")]
        id: String,
    },
    /// Create a playlist, optionally starting it with tracks.
    Create {
        /// The playlist's name.
        #[arg(value_name = "NAME")]
        name: String,
        /// A track to start the playlist with. Repeat for more.
        #[arg(long = "track", value_name = "TRACK_ID")]
        tracks: Vec<String>,
    },
    /// Rename a playlist.
    Rename {
        /// The playlist id.
        #[arg(value_name = "ID")]
        id: String,
        /// The new name.
        #[arg(value_name = "NAME")]
        name: String,
    },
    /// Delete a playlist together with its entries.
    Delete {
        /// The playlist id.
        #[arg(value_name = "ID")]
        id: String,
    },
    /// Append tracks to a playlist, skipping exact duplicates.
    Add {
        /// The playlist id.
        #[arg(value_name = "ID")]
        id: String,
        /// The tracks to append.
        #[arg(value_name = "TRACK_ID", required = true)]
        tracks: Vec<String>,
    },
    /// Remove every occurrence of the given tracks from a playlist.
    Remove {
        /// The playlist id.
        #[arg(value_name = "ID")]
        id: String,
        /// The tracks to remove.
        #[arg(value_name = "TRACK_ID", required = true)]
        tracks: Vec<String>,
    },
    /// Replace a playlist's entry order with a complete new order.
    Reorder {
        /// The playlist id.
        #[arg(value_name = "ID")]
        id: String,
        /// The complete new order: every current entry id, once each.
        #[arg(value_name = "TRACK_ID")]
        tracks: Vec<String>,
    },
}

/// Run one `playlist` verb.
pub fn run(
    command: &PlaylistCommand,
    global: &Command,
    resolve: StorePathResolver,
) -> CommandResult {
    let store_path = store_path(global, resolve)?;
    match command {
        PlaylistCommand::List => list(&store_path),
        PlaylistCommand::Show { id } => show(&store_path, id),
        PlaylistCommand::Create { name, tracks } => {
            with_runtime(&store_path, |runtime| create(runtime, name, tracks))
        }
        PlaylistCommand::Rename { id, name } => {
            with_runtime(&store_path, |runtime| rename(runtime, id, name))
        }
        PlaylistCommand::Delete { id } => with_runtime(&store_path, |runtime| delete(runtime, id)),
        PlaylistCommand::Add { id, tracks } => {
            with_runtime(&store_path, |runtime| add(runtime, id, tracks))
        }
        PlaylistCommand::Remove { id, tracks } => {
            with_runtime(&store_path, |runtime| remove(runtime, id, tracks))
        }
        PlaylistCommand::Reorder { id, tracks } => {
            with_runtime(&store_path, |runtime| reorder(runtime, id, tracks))
        }
    }
}

/// `playlist list`: every playlist's id, name, size and creation time.
fn list(store_path: &Path) -> CommandResult {
    let mut session = view_session(store_path)?;
    let playlists = session.session_views.playlists();

    let json = serde_json::Value::Array(playlists.iter().map(playlist_json).collect());
    let mut table = ListTable::new(&["ID", "NAME", "TRACKS", "CREATED"]);
    for playlist in playlists.iter() {
        table.push(vec![
            playlist.id.0.clone(),
            playlist.name.clone(),
            playlist.tracks.len().to_string(),
            created_text(playlist.created),
        ]);
    }
    Ok(Report::new(table.lines(), json))
}

/// `playlist show <ID>`: one playlist's ordered entries.
fn show(store_path: &Path, id: &str) -> CommandResult {
    let mut session = view_session(store_path)?;
    let views = &mut session.session_views;
    let playlist_id = PlaylistId(id.to_string());

    let name = views
        .playlists()
        .iter()
        .find(|playlist| playlist.id == playlist_id)
        .map(|playlist| playlist.name.clone())
        .ok_or_else(|| no_such_playlist(id))?;
    let view = views
        .playlist_view(&playlist_id)
        .ok_or_else(|| no_such_playlist(id))?;

    let json = serde_json::json!({
        "id": playlist_id.0,
        "name": name,
        "entries": view
            .rows
            .iter()
            .map(|(entry_id, track, valid)| serde_json::json!({
                "id": entry_id.0,
                "valid": valid,
                "track": track.as_ref().map(track_json),
            }))
            .collect::<Vec<_>>(),
    });

    let mut table = ListTable::new(&["ID", "VALID", "TITLE", "ARTIST", "ALBUM"]);
    for (entry_id, track, valid) in view.rows.iter() {
        table.push(vec![
            entry_id.0.clone(),
            valid.to_string(),
            track
                .as_ref()
                .map_or_else(|| "(missing)".to_string(), display_title),
            track
                .as_ref()
                .map_or_else(|| "(missing)".to_string(), display_artist),
            track
                .as_ref()
                .map_or_else(|| "(missing)".to_string(), display_album),
        ]);
    }
    Ok(Report::new(table.lines(), json))
}

/// `playlist create <NAME> [--track <TRACK_ID>]...`.
fn create(runtime: &mut AppRuntime, name: &str, tracks: &[String]) -> CommandResult {
    let name = judge_name(name)?;
    let initial: Vec<TrackId> = tracks.iter().map(|id| TrackId(id.clone())).collect();
    let id = runtime
        .playlists
        .create_playlist(&name, &initial)
        .map_err(store_error)?;

    // Re-read the created row so the report answers what the store holds —
    // its id, its name and how many entries actually landed.
    let playlist = require_playlist(runtime, &id)?;
    let json = serde_json::json!({
        "id": playlist.id.0,
        "name": playlist.name,
        "track_count": playlist.tracks.len(),
    });
    Ok(Report::new(
        vec![format!("Created {} ({})", playlist.name, playlist.id.0)],
        json,
    ))
}

/// `playlist rename <ID> <NAME>`.
fn rename(runtime: &mut AppRuntime, id: &str, name: &str) -> CommandResult {
    let name = judge_name(name)?;
    let playlist_id = PlaylistId(id.to_string());
    let renamed = runtime
        .playlists
        .rename_playlist(&playlist_id, &name)
        .map_err(store_error)?;
    if !renamed {
        return Err(no_such_playlist(id));
    }

    let json = serde_json::json!({
        "id": playlist_id.0,
        "name": name,
        "renamed": true,
    });
    Ok(Report::new(
        vec![format!("Renamed {} to {}", playlist_id.0, name)],
        json,
    ))
}

/// `playlist delete <ID>`.
fn delete(runtime: &mut AppRuntime, id: &str) -> CommandResult {
    let playlist_id = PlaylistId(id.to_string());
    let deleted = runtime
        .playlists
        .delete_playlist(&playlist_id)
        .map_err(store_error)?;
    if !deleted {
        return Err(no_such_playlist(id));
    }

    let json = serde_json::json!({ "id": playlist_id.0, "deleted": true });
    Ok(Report::new(
        vec![format!("Deleted {}", playlist_id.0)],
        json,
    ))
}

/// `playlist add <ID> <TRACK_ID>...`.
///
/// The playlist must exist before anything is written: the store answers
/// `false` for an unknown playlist just as it does for a duplicate entry, so
/// checking first is what tells the two apart.
fn add(runtime: &mut AppRuntime, id: &str, tracks: &[String]) -> CommandResult {
    let playlist_id = PlaylistId(id.to_string());
    require_playlist(runtime, &playlist_id)?;

    let mut added = 0_usize;
    let mut skipped = 0_usize;
    for track in tracks {
        let track_id = TrackId(track.clone());
        if runtime
            .playlists
            .add_playlist_entry(&playlist_id, &track_id)
            .map_err(store_error)?
        {
            added += 1;
        } else {
            skipped += 1;
        }
    }

    let json = serde_json::json!({
        "id": playlist_id.0,
        "added": added,
        "skipped": skipped,
    });
    Ok(Report::new(
        vec![format!("Added {added}, skipped {skipped}")],
        json,
    ))
}

/// `playlist remove <ID> <TRACK_ID>...`.
fn remove(runtime: &mut AppRuntime, id: &str, tracks: &[String]) -> CommandResult {
    let playlist_id = PlaylistId(id.to_string());
    require_playlist(runtime, &playlist_id)?;

    let mut removed = 0_usize;
    let mut skipped = 0_usize;
    for track in tracks {
        let track_id = TrackId(track.clone());
        if runtime
            .playlists
            .remove_playlist_entries(&playlist_id, &track_id)
            .map_err(store_error)?
        {
            removed += 1;
        } else {
            skipped += 1;
        }
    }

    let json = serde_json::json!({
        "id": playlist_id.0,
        "removed": removed,
        "skipped": skipped,
    });
    Ok(Report::new(
        vec![format!("Removed {removed}, skipped {skipped}")],
        json,
    ))
}

/// `playlist reorder <ID> <TRACK_ID>...`.
///
/// The new order is the playlist's complete entry list, so it is checked
/// against the current entries before anything is written: a list that is
/// not a permutation — a missing entry, an extra id, a duplicate — would
/// otherwise rewrite the playlist to something the user never asked for.
fn reorder(runtime: &mut AppRuntime, id: &str, tracks: &[String]) -> CommandResult {
    let playlist_id = PlaylistId(id.to_string());
    let playlist = require_playlist(runtime, &playlist_id)?;

    let current: Vec<String> = playlist
        .tracks
        .iter()
        .map(|track| track.0.clone())
        .collect();
    if !is_permutation(&current, tracks) {
        return Err(CliError::new(format!(
            "the new order is not a permutation of the playlist's {} entries: \
             list every current entry id once each",
            current.len()
        )));
    }

    let ordered: Vec<TrackId> = tracks.iter().map(|track| TrackId(track.clone())).collect();
    runtime
        .playlists
        .reorder_playlist_entries(&playlist_id, &ordered)
        .map_err(store_error)?;

    let json = serde_json::json!({
        "id": playlist_id.0,
        "reordered": true,
        "tracks": tracks,
    });
    Ok(Report::new(
        vec![format!(
            "Reordered {} ({} entries)",
            playlist_id.0,
            tracks.len()
        )],
        json,
    ))
}

/// Whether `supplied` is a permutation of `current`: the same multiset of
/// entry ids, so nothing is dropped, added or duplicated.
fn is_permutation(current: &[String], supplied: &[String]) -> bool {
    if current.len() != supplied.len() {
        return false;
    }
    let mut current = current.to_vec();
    let mut supplied = supplied.to_vec();
    current.sort();
    supplied.sort();
    current == supplied
}

/// The playlist `id` names, or the refusal an unknown id answers.
fn require_playlist(runtime: &mut AppRuntime, id: &PlaylistId) -> Result<Playlist, CliError> {
    runtime
        .playlists
        .load_playlists()
        .map_err(store_error)?
        .into_iter()
        .find(|playlist| &playlist.id == id)
        .ok_or_else(|| no_such_playlist(&id.0))
}

/// The refusal an unknown playlist id answers.
fn no_such_playlist(id: &str) -> CliError {
    CliError::new(format!("no playlist has id {id}"))
}

/// The CLI's error for a store failure: the keyed message, rendered as its
/// English dictionary sentence.
fn store_error(error: StoreError) -> CliError {
    CliError::new(messages::render(&error.to_detail()).text)
}

/// The JSON object for one playlist in the `list` report.
fn playlist_json(playlist: &Playlist) -> serde_json::Value {
    serde_json::json!({
        "id": playlist.id.0,
        "name": playlist.name,
        "track_count": playlist.tracks.len(),
        "created_at": playlist.created.and_then(epoch_seconds),
    })
}

/// The creation time as text, or "(unknown)" when the store did not record it.
fn created_text(created: Option<std::time::SystemTime>) -> String {
    created
        .and_then(epoch_seconds)
        .map_or_else(|| "(unknown)".to_string(), |seconds| format!("{seconds}"))
}
