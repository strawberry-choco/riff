//! The one track rendering every CLI command shares.
//!
//! A Track appears in several commands — `library tracks`, `library track`,
//! `library folder`, `library flagged`, `playlist show` — and a script that
//! reads one of those JSON documents reads them all the same way. The JSON
//! object and the human cells are defined here once, so the commands cannot
//! drift apart.

use std::time::{SystemTime, UNIX_EPOCH};

use riff_backend::domain::Track;

/// The shared track JSON object every CLI command answers with.
///
/// The id and the path are both the track's full file path: a track's
/// identity is its path, and every id-taking command accepts it verbatim.
#[must_use]
pub fn track_json(track: &Track) -> serde_json::Value {
    serde_json::json!({
        "id": track.id.0,
        "path": track.file_path.display().to_string(),
        "title": track.metadata.title,
        "artist": track.metadata.artist,
        "album": track.metadata.album,
        "album_artist": track.metadata.album_artist,
        "genre": track.metadata.genre,
        "year": track.metadata.year,
        "track_number": track.metadata.track_number,
        "disc_number": track.metadata.disc_number,
        "duration": track.duration.map(|duration| duration.as_secs_f64()),
        "sample_rate": track.sample_rate,
        "channels": track.channels,
        "play_count": track.play_count,
        "favorite": track.favorite,
        "last_played": track.last_played.and_then(epoch_seconds),
        "date_added": track.date_added.and_then(epoch_seconds),
        "replaygain_track_gain": track.metadata.replaygain_track_gain,
        "replaygain_track_peak": track.metadata.replaygain_track_peak,
        "replaygain_album_gain": track.metadata.replaygain_album_gain,
        "replaygain_album_peak": track.metadata.replaygain_album_peak,
    })
}

/// The display title: the tag's title, or the file name when it has none.
#[must_use]
pub fn display_title(track: &Track) -> String {
    track.metadata.display_title(&track.file_path)
}

/// The display artist: the tag's artist, or "(none)" when it has none.
#[must_use]
pub fn display_artist(track: &Track) -> String {
    track
        .metadata
        .artist
        .clone()
        .unwrap_or_else(|| "(none)".to_string())
}

/// The display album: the tag's album, or "(none)" when it has none.
#[must_use]
pub fn display_album(track: &Track) -> String {
    track
        .metadata
        .album
        .clone()
        .unwrap_or_else(|| "(none)".to_string())
}

/// The display album artist, falling back to the track artist.
#[must_use]
pub fn display_album_artist(track: &Track) -> String {
    track
        .metadata
        .album_artist
        .clone()
        .or_else(|| track.metadata.artist.clone())
        .unwrap_or_else(|| "(none)".to_string())
}

/// The display genre, or "(none)" when the track has none.
#[must_use]
pub fn display_genre(track: &Track) -> String {
    track
        .metadata
        .genre
        .clone()
        .unwrap_or_else(|| "(none)".to_string())
}

/// A duration as seconds with one decimal place, or "(unknown)".
#[must_use]
pub fn duration_text(duration: Option<std::time::Duration>) -> String {
    duration.map_or_else(
        || "(unknown)".to_string(),
        |duration| format!("{:.1}s", duration.as_secs_f64()),
    )
}

/// A timestamp as seconds since the Unix epoch, `None` when it precedes it.
#[must_use]
pub fn epoch_seconds(time: SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH).ok().map(|at| at.as_secs())
}
