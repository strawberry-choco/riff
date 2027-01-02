//! The `library` noun: reads of the catalogued collection.
//!
//! Every command here is read-only, so it runs on the lightweight
//! [`ViewSession`](riff_backend::composition::ViewSession) — the store opened
//! and migrated, the one read seam wired over it, and no worker thread, no
//! watcher, no volume poller and no audio host.
//!
//! Every listing answers the same shape in both modes: one shared track JSON
//! object, one shared listing table, and nothing at all on stdout when the
//! listing is empty (in JSON mode an empty listing is `[]`).

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use clap::{Subcommand, ValueEnum};

use riff_backend::app::Finding;
use riff_backend::app::MutexExt;
use riff_backend::app::errors::StoreError;
use riff_backend::app::peel_verbatim_prefix;
use riff_backend::app::state::TrackSort;
use riff_backend::app::store::{FidelityFacts, FlaggedTrack, FullScanSummary, SortDirection};
use riff_backend::app::views::SessionViews;
use riff_backend::composition::AppRuntime;
use riff_backend::domain::{Album, Artist, GenreCount, TrackId};

use crate::command::{Command, StorePathResolver, ToggleArg, store_path};
use crate::messages;
use crate::output::{CliError, CommandResult, ListTable, Report, Table};
use crate::track::{
    display_album, display_album_artist, display_artist, display_genre, display_title,
    duration_text, epoch_seconds, track_json,
};

/// The `library` noun's verbs.
#[derive(Debug, Subcommand)]
pub enum LibraryCommand {
    /// Show the collection's counts and the last full-scan summary.
    Stats,
    /// List catalogued tracks, newest-first is not assumed: the canonical
    /// order by default.
    Tracks {
        /// Filter the listing: matches title, artist, album and album artist.
        #[arg(long, value_name = "QUERY")]
        query: Option<String>,
        /// The listing's sort order.
        #[arg(long, value_enum, value_name = "SORT", default_value_t = SortArg::NumberAsc)]
        sort: SortArg,
        /// How many tracks to show. `0` shows every track.
        #[arg(long, value_name = "N", default_value_t = 50)]
        limit: usize,
        /// How many tracks to skip from the start of the listing.
        #[arg(long, value_name = "N", default_value_t = 0)]
        offset: usize,
    },
    /// Show one track's full metadata. The id is the track's full file path.
    Track {
        /// The track id (its full file path).
        #[arg(value_name = "TRACK_ID")]
        track_id: String,
    },
    /// List every artist in the collection.
    Artists,
    /// List every album in the collection.
    Albums,
    /// List every genre in the collection.
    Genres,
    /// List one folder's direct subfolders and tracks.
    Folder {
        /// The folder to list.
        #[arg(value_name = "PATH")]
        path: PathBuf,
    },
    /// List the tracks flagged by the Fidelity Pass.
    Flagged,
    /// Show one track's Fidelity Passport summary.
    Passport {
        /// The track id (its full file path).
        #[arg(value_name = "TRACK_ID")]
        track_id: String,
    },
    /// Set or clear one track's favorite flag.
    Favorite {
        /// The track id (its full file path).
        #[arg(value_name = "TRACK_ID")]
        track_id: String,
        /// Whether the track is a favorite.
        #[arg(value_enum)]
        state: ToggleArg,
    },
    /// Clear the catalogued collection. Requires --force.
    Clear {
        /// Confirm the clear: this deletes every catalogued track, album and
        /// artist from the Application Store. The files on disk are never
        /// touched.
        #[arg(long)]
        force: bool,
    },
    /// Recompute the indexed path keys of every catalogued track.
    RebuildPathKeys,
}

/// The track-listing sort orders the CLI accepts.
///
/// The names are the persisted sort vocabulary's, lowercased and kebab-cased.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SortArg {
    /// Canonical order, ascending (track number within an album, path order).
    #[value(alias = "number")]
    NumberAsc,
    /// Canonical order, reversed.
    NumberDesc,
    /// Title A–Z.
    #[value(alias = "title")]
    TitleAsc,
    /// Title Z–A.
    TitleDesc,
    /// Artist A–Z.
    #[value(alias = "artist")]
    ArtistAsc,
    /// Artist Z–A.
    ArtistDesc,
    /// Album A–Z.
    #[value(alias = "album")]
    AlbumAsc,
    /// Album Z–A.
    AlbumDesc,
    /// Length, shortest first.
    #[value(alias = "duration")]
    DurationAsc,
    /// Length, longest first.
    DurationDesc,
}

impl SortArg {
    /// The backend sort mode this spelling names.
    fn sort(self) -> TrackSort {
        match self {
            Self::NumberAsc => TrackSort::NumberAsc,
            Self::NumberDesc => TrackSort::NumberDesc,
            Self::TitleAsc => TrackSort::TitleAsc,
            Self::TitleDesc => TrackSort::TitleDesc,
            Self::ArtistAsc => TrackSort::ArtistAsc,
            Self::ArtistDesc => TrackSort::ArtistDesc,
            Self::AlbumAsc => TrackSort::AlbumAsc,
            Self::AlbumDesc => TrackSort::AlbumDesc,
            Self::DurationAsc => TrackSort::DurationAsc,
            Self::DurationDesc => TrackSort::DurationDesc,
        }
    }
}

/// Run one `library` verb.
pub fn run(
    command: &LibraryCommand,
    global: &Command,
    resolve: StorePathResolver,
) -> CommandResult {
    let store = store_path(global, resolve)?;
    // The read-only verbs run on the lightweight view session; the
    // maintenance writes run on the full runtime, whose store wiring is the
    // mutation path.
    match command {
        LibraryCommand::Favorite { track_id, state } => {
            crate::session::with_runtime(&store, |runtime| {
                favorite(runtime, track_id, state.enabled())
            })
        }
        LibraryCommand::Clear { force } => {
            crate::session::with_runtime(&store, |runtime| clear(runtime, *force))
        }
        LibraryCommand::RebuildPathKeys => crate::session::with_runtime(&store, rebuild_path_keys),
        LibraryCommand::Stats => read(&store, |views| Ok(stats(views))),
        LibraryCommand::Tracks {
            query,
            sort,
            limit,
            offset,
        } => read(&store, |views| {
            Ok(tracks(
                views,
                query.as_deref().unwrap_or(""),
                sort.sort(),
                *limit,
                *offset,
            ))
        }),
        LibraryCommand::Track { track_id } => read(&store, |views| track(views, track_id)),
        LibraryCommand::Artists => read(&store, |views| Ok(artists(views))),
        LibraryCommand::Albums => read(&store, |views| Ok(albums(views))),
        LibraryCommand::Genres => read(&store, |views| Ok(genres(views))),
        LibraryCommand::Folder { path } => read(&store, |views| Ok(folder(views, path))),
        LibraryCommand::Flagged => read(&store, |views| Ok(flagged(views))),
        LibraryCommand::Passport { track_id } => read(&store, |views| passport(views, track_id)),
    }
}

/// Run one read-only verb over the lightweight view session.
fn read(
    store_path: &Path,
    command: impl FnOnce(&mut SessionViews) -> CommandResult,
) -> CommandResult {
    let mut session = crate::session::view_session(store_path)?;
    command(&mut session.session_views)
}

/// `library stats`: the collection's counts and the last full-scan summary.
///
/// The counts come from the read seam's sidebar counts — the same numbers
/// the app's sidebar shows — and the summary from the last full scan the
/// store recorded.
fn stats(views: &mut SessionViews) -> Report {
    let counts = views.sidebar_counts(0);
    let last_scan = views.last_full_scan_summary();

    let json = serde_json::json!({
        "tracks": counts.tracks,
        "artists": counts.artists,
        "albums": counts.albums,
        "genres": counts.genres,
        "flagged": counts.flagged,
        "playlists": counts.playlists.len(),
        "last_scan": last_scan.as_ref().map(scan_json),
    });

    let mut table = Table::new();
    table.push("Tracks", counts.tracks.to_string());
    table.push("Artists", counts.artists.to_string());
    table.push("Albums", counts.albums.to_string());
    table.push("Genres", counts.genres.to_string());
    table.push("Flagged", counts.flagged.to_string());
    table.push("Playlists", counts.playlists.len().to_string());
    table.push(
        "Last scan",
        last_scan
            .as_ref()
            .map_or_else(|| "never".to_string(), scan_line),
    );

    Report::new(table.lines(), json)
}

/// `library tracks`: a paged, filtered, sorted listing of catalogued tracks.
fn tracks(
    views: &mut SessionViews,
    query: &str,
    sort: TrackSort,
    limit: usize,
    offset: usize,
) -> Report {
    let total = views.track_count(query, sort);
    let end = if limit == 0 {
        total
    } else {
        offset.saturating_add(limit).min(total)
    };
    let mut rows = Vec::new();
    for index in offset.min(total)..end {
        if let Some(track) = views.track_row(query, sort, index) {
            rows.push(track);
        }
    }

    let json = serde_json::Value::Array(rows.iter().map(|track| track_json(track)).collect());
    let mut table = ListTable::new(&["ID", "TITLE", "ARTIST", "ALBUM", "DURATION"]);
    for track in &rows {
        table.push(vec![
            track.id.0.clone(),
            display_title(track),
            display_artist(track),
            display_album(track),
            duration_text(track.duration),
        ]);
    }
    Report::new(table.lines(), json)
}

/// `library track <id>`: one track's full metadata.
fn track(views: &mut SessionViews, track_id: &str) -> CommandResult {
    let id = TrackId(track_id.to_string());
    let track = views
        .selected_track(&id)
        .ok_or_else(|| CliError::new(format!("no track matches {track_id}")))?;

    let json = track_json(&track);
    let mut table = Table::new();
    table.push("ID", track.id.0.clone());
    table.push("Path", track.file_path.display().to_string());
    table.push("Title", display_title(&track));
    table.push("Artist", display_artist(&track));
    table.push("Album", display_album(&track));
    table.push("Album artist", display_album_artist(&track));
    table.push("Genre", display_genre(&track));
    table.push("Year", optional_number(track.metadata.year));
    table.push("Track", optional_number(track.metadata.track_number));
    table.push("Disc", optional_number(track.metadata.disc_number));
    table.push("Duration", duration_text(track.duration));
    table.push("Sample rate", optional_number(track.sample_rate));
    table.push("Channels", optional_number(track.channels));
    table.push("Play count", track.play_count.to_string());
    table.push("Favorite", track.favorite.to_string());
    table.push("Last played", timestamp_text(track.last_played));
    table.push("Date added", timestamp_text(track.date_added));
    table.push(
        "Track gain",
        optional_float(track.metadata.replaygain_track_gain.map(f64::from), " dB"),
    );
    table.push(
        "Track peak",
        optional_float(track.metadata.replaygain_track_peak.map(f64::from), ""),
    );
    table.push(
        "Album gain",
        optional_float(track.metadata.replaygain_album_gain.map(f64::from), " dB"),
    );
    table.push(
        "Album peak",
        optional_float(track.metadata.replaygain_album_peak.map(f64::from), ""),
    );

    Ok(Report::new(table.lines(), json))
}

/// `library artists`: every artist with its albums.
fn artists(views: &mut SessionViews) -> Report {
    let total = views.artist_count(SortDirection::Ascending);
    let mut rows: Vec<Artist> = Vec::with_capacity(total);
    for index in 0..total {
        if let Some(artist) = views.artist_row(SortDirection::Ascending, index) {
            rows.push(Artist {
                name: artist.name.clone(),
                albums: artist.albums.clone(),
            });
        }
    }

    let json = serde_json::Value::Array(
        rows.iter()
            .map(|artist| {
                serde_json::json!({
                    "name": artist.name,
                    "albums": artist.albums,
                })
            })
            .collect(),
    );
    let mut table = ListTable::new(&["ARTIST", "ALBUMS"]);
    for artist in &rows {
        table.push(vec![artist.name.clone(), artist.albums.len().to_string()]);
    }
    Report::new(table.lines(), json)
}

/// `library albums`: every album with its track ids.
fn albums(views: &mut SessionViews) -> Report {
    let total = views.album_count(SortDirection::Ascending);
    let mut rows: Vec<Album> = Vec::with_capacity(total);
    for index in 0..total {
        if let Some(album) = views.album_row(SortDirection::Ascending, index) {
            rows.push(Album {
                title: album.title.clone(),
                artist: album.artist.clone(),
                tracks: album.tracks.clone(),
                year: album.year,
                genre: album.genre.clone(),
            });
        }
    }

    let json = serde_json::Value::Array(
        rows.iter()
            .map(|album| {
                serde_json::json!({
                    "title": album.title,
                    "artist": album.artist,
                    "year": album.year,
                    "genre": album.genre,
                    "tracks": album.tracks.iter().map(|id| id.0.clone()).collect::<Vec<_>>(),
                })
            })
            .collect(),
    );
    let mut table = ListTable::new(&["TITLE", "ARTIST", "YEAR", "TRACKS"]);
    for album in &rows {
        table.push(vec![
            album.title.clone(),
            album.artist.clone(),
            optional_number(album.year),
            album.tracks.len().to_string(),
        ]);
    }
    Report::new(table.lines(), json)
}

/// `library genres`: every genre with its track count.
fn genres(views: &mut SessionViews) -> Report {
    let total = views.genre_count(SortDirection::Ascending);
    let mut rows: Vec<GenreCount> = Vec::with_capacity(total);
    for index in 0..total {
        if let Some(genre) = views.genre_row(SortDirection::Ascending, index) {
            rows.push(GenreCount {
                genre: genre.genre.clone(),
                tracks: genre.tracks,
            });
        }
    }

    let json = serde_json::Value::Array(
        rows.iter()
            .map(|genre| {
                serde_json::json!({
                    "genre": genre.genre,
                    "tracks": genre.tracks,
                })
            })
            .collect(),
    );
    let mut table = ListTable::new(&["GENRE", "TRACKS"]);
    for genre in &rows {
        table.push(vec![genre.genre.clone(), genre.tracks.to_string()]);
    }
    Report::new(table.lines(), json)
}

/// `library folder <path>`: one folder's direct subfolders and tracks.
///
/// The path is canonicalised first when it exists on disk: the store indexes
/// canonical paths, so a folder typed the way a shell shows it still names
/// the rows it holds. The canonical form is then peeled to the plain spelling
/// the store holds on Windows (`std::fs::canonicalize` returns `\\?\C:\...`),
/// the same conversion ingestion registration applies; a path with no plain
/// equivalent stays verbatim.
fn folder(views: &mut SessionViews, path: &Path) -> Report {
    let folder = std::fs::canonicalize(path).map_or_else(
        |_| path.to_path_buf(),
        |canonical| PathBuf::from(peel_verbatim_prefix(&canonical.to_string_lossy())),
    );
    let folders = views.folder_children(&folder);
    let tracks = views.folder_direct_tracks(&folder);

    let json = serde_json::json!({
        "folders": folders.iter().map(|folder| folder.display().to_string()).collect::<Vec<_>>(),
        "tracks": tracks.iter().map(track_json).collect::<Vec<_>>(),
    });

    let mut table = ListTable::new(&["KIND", "PATH"]);
    for folder in folders.iter() {
        table.push(vec!["folder".to_string(), folder.display().to_string()]);
    }
    for track in tracks.iter() {
        table.push(vec!["track".to_string(), track.id.0.clone()]);
    }
    Report::new(table.lines(), json)
}

/// `library flagged`: the Fidelity Pass's flagged review list.
fn flagged(views: &mut SessionViews) -> Report {
    let total = views.flagged_coverage().flagged;
    let mut rows: Vec<FlaggedTrack> = Vec::with_capacity(total);
    for index in 0..total {
        if let Some(row) = views.flagged_window(index) {
            rows.push(FlaggedTrack {
                track: row.track.clone(),
                status: row.status,
                error: row.error.clone(),
                finding_mask: row.finding_mask,
                cutoff_hz: row.cutoff_hz,
            });
        }
    }

    let json = serde_json::Value::Array(
        rows.iter()
            .map(|row| {
                serde_json::json!({
                    "track": track_json(&row.track),
                    "status": row.status.as_str(),
                    "error": row.error,
                    "finding_mask": row.finding_mask,
                })
            })
            .collect(),
    );
    let mut table = ListTable::new(&["ID", "TITLE", "STATUS", "ERROR"]);
    for row in &rows {
        table.push(vec![
            row.track.id.0.clone(),
            display_title(&row.track),
            row.status.as_str().to_string(),
            row.error.clone().unwrap_or_default(),
        ]);
    }
    Report::new(table.lines(), json)
}

/// `library passport <id>`: one track's Fidelity Passport summary.
fn passport(views: &mut SessionViews, track_id: &str) -> CommandResult {
    let id = TrackId(track_id.to_string());
    if views.selected_track(&id).is_none() {
        return Err(CliError::new(format!("no track matches {track_id}")));
    }
    let read = views.track_fidelity(&id).ok_or_else(|| {
        CliError::new(format!(
            "track {track_id} has no Fidelity Passport: run a fidelity pass first"
        ))
    })?;

    let json = serde_json::json!({
        "id": read.row.path.0,
        "analysis_version": read.row.analysis_version,
        "status": read.row.status.as_str(),
        "error": read.row.error,
        "finding_mask": read.row.finding_mask,
        "findings": read.findings.iter().map(finding_json).collect::<Vec<_>>(),
        "facts": read.row.facts.as_ref().map(facts_json),
    });

    let mut table = Table::new();
    table.push("ID", read.row.path.0.clone());
    table.push("Status", read.row.status.as_str().to_string());
    table.push(
        "Error",
        read.row
            .error
            .clone()
            .unwrap_or_else(|| "(none)".to_string()),
    );
    table.push(
        "Findings",
        if read.findings.is_empty() {
            "(none)".to_string()
        } else {
            read.findings
                .iter()
                .map(finding_line)
                .collect::<Vec<_>>()
                .join("; ")
        },
    );
    if let Some(facts) = &read.row.facts {
        table.push("Codec", facts.codec.stored_name().to_string());
        table.push("Sample rate", facts.sample_rate.to_string());
        table.push("Channels", facts.channels.to_string());
        table.push("Bit depth", optional_number(facts.bit_depth));
        table.push("Loudness", optional_float(facts.loudness_lufs, " LUFS"));
        table.push("True peak", optional_float(facts.true_peak_dbtp, " dBTP"));
        table.push(
            "Sample peak",
            optional_float(facts.sample_peak_dbfs, " dBFS"),
        );
        table.push("Clipped samples", facts.clipped_samples.to_string());
        table.push("Decoded frames", facts.decoded_frames.to_string());
        table.push("Integrity", facts.integrity.as_str().to_string());
    }

    Ok(Report::new(table.lines(), json))
}

/// One finding as a JSON object: its kind and its measured detail.
fn finding_json(finding: &Finding) -> serde_json::Value {
    let (kind, detail) = finding_parts(finding);
    serde_json::json!({ "kind": kind, "detail": detail })
}

/// One finding as a human line.
fn finding_line(finding: &Finding) -> String {
    let (kind, detail) = finding_parts(finding);
    format!("{kind}: {detail}")
}

/// The stable kind name and the measured detail of one finding.
fn finding_parts(finding: &Finding) -> (&'static str, String) {
    match finding {
        Finding::Clipped { samples, runs } => (
            "Clipped",
            format!("{samples} samples in {runs} clipped runs"),
        ),
        Finding::IntegrityMismatch => (
            "IntegrityMismatch",
            "the container's checksum did not match the decoded audio".to_string(),
        ),
        Finding::Truncated {
            decoded_frames,
            expected_frames,
        } => (
            "Truncated",
            format!("{decoded_frames} of {expected_frames} declared frames decoded"),
        ),
        Finding::PossibleTranscode {
            sources,
            cutoff_hz,
            edge_db_per_octave,
        } => (
            "PossibleTranscode",
            match sources {
                riff_backend::app::fidelity::TranscodeSource::Deep => {
                    "deep verification found lossy-encoding evidence".to_string()
                }
                riff_backend::app::fidelity::TranscodeSource::SpectrumAndDeep => format!(
                    "spectrum stops at {:.0} Hz ({:.1} dB/oct) and deep verification found lossy-encoding evidence",
                    cutoff_hz.unwrap_or_default(),
                    edge_db_per_octave.unwrap_or_default()
                ),
                riff_backend::app::fidelity::TranscodeSource::Spectrum => format!(
                    "spectrum stops at {:.0} Hz ({:.1} dB/oct)",
                    cutoff_hz.unwrap_or_default(),
                    edge_db_per_octave.unwrap_or_default()
                ),
            },
        ),
        Finding::PossibleMixedSources => (
            "PossibleMixedSources",
            "deep verification found lossy and lossless content in one file".to_string(),
        ),
        Finding::PossibleUpscale {
            bandwidth_hz,
            sample_rate,
        } => (
            "PossibleUpscale",
            format!("bandwidth {bandwidth_hz:.0} Hz at a {sample_rate} Hz sample rate"),
        ),
        Finding::PossibleNarrowBand { cutoff_hz, reason } => (
            "PossibleNarrowBand",
            format!(
                "spectrum narrows at {cutoff_hz:.0} Hz ({})",
                match reason {
                    riff_backend::app::fidelity::NarrowBandReason::AmbiguityBand => {
                        "ambiguity band"
                    }
                    riff_backend::app::fidelity::NarrowBandReason::NarrowedWithoutStableSteepWall => {
                        "narrowed without a stable steep wall"
                    }
                }
            ),
        ),
        Finding::PossibleInflatedBitDepth {
            declared_bits,
            effective_bits,
        } => (
            "PossibleInflatedBitDepth",
            format!("{declared_bits}-bit container carrying {effective_bits}-bit samples"),
        ),
        Finding::Unreadable { reason } => ("Unreadable", reason.clone()),
    }
}

/// The JSON object for one Fidelity Passport's measured facts.
fn facts_json(facts: &FidelityFacts) -> serde_json::Value {
    serde_json::json!({
        "codec": facts.codec.stored_name(),
        "sample_rate": facts.sample_rate,
        "channels": facts.channels,
        "bit_depth": facts.bit_depth,
        "bitrate_bps": facts.bitrate_bps,
        "loudness_lufs": facts.loudness_lufs,
        "true_peak_dbtp": facts.true_peak_dbtp,
        "sample_peak_dbfs": facts.sample_peak_dbfs,
        "loudness_range_lu": facts.loudness_range_lu,
        "plr_lu": facts.plr_lu,
        "clipped_samples": facts.clipped_samples,
        "clipped_runs": facts.clipped_runs,
        "bandwidth_hz": facts.bandwidth_hz,
        "edge_db_per_octave": facts.edge_db_per_octave,
        "dead_zone_share": facts.dead_zone_share,
        "cutoff_hz": facts.cutoff_hz,
        "cutoff_stability_share": facts.cutoff_stability_share,
        "cutoff_spread_khz": facts.cutoff_spread_khz,
        "spectral_hole_density": facts.spectral_hole_density,
        "resample_fingerprint": facts
            .resample_fingerprint
            .map(riff_backend::app::store::ResampleFingerprint::as_str),
        "effective_bit_depth": facts.effective_bit_depth,
        "expected_frames": facts.expected_frames,
        "decoded_frames": facts.decoded_frames,
        "integrity": facts.integrity.as_str(),
    })
}

/// The JSON shape of one full-scan summary.
fn scan_json(summary: &FullScanSummary) -> serde_json::Value {
    serde_json::json!({
        "at": summary
            .at
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |at| at.as_secs()),
        "files": summary.files,
        "errors": summary.errors,
    })
}

/// The human line of one full-scan summary.
fn scan_line(summary: &FullScanSummary) -> String {
    format!("{} files, {} errors", summary.files, summary.errors)
}

/// An optional number as text, or "(unknown)".
fn optional_number(value: Option<impl std::fmt::Display>) -> String {
    value.map_or_else(|| "(unknown)".to_string(), |value| value.to_string())
}

/// An optional float with a unit suffix, or "(unknown)".
fn optional_float(value: Option<f64>, unit: &str) -> String {
    value.map_or_else(
        || "(unknown)".to_string(),
        |value| format!("{value:.2}{unit}"),
    )
}

/// A timestamp as text, or "(never)" when absent.
fn timestamp_text(value: Option<SystemTime>) -> String {
    value
        .and_then(epoch_seconds)
        .map_or_else(|| "(never)".to_string(), |seconds| format!("{seconds}"))
}

// --- maintenance writes ----------------------------------------------------

/// `library favorite <TRACK_ID> <on|off>`: set or clear one track's
/// favorite flag.
///
/// The flag is one immediate durable write through the mutations port, the
/// same write the track menu's favorite toggle makes. An unknown track id
/// fails before the write: the store would change nothing, so the command
/// says so itself.
fn favorite(runtime: &mut AppRuntime, track_id: &str, favorite: bool) -> CommandResult {
    let id = TrackId(track_id.to_string());
    if runtime.session_views.selected_track(&id).is_none() {
        return Err(CliError::new(format!("no track matches {track_id}")));
    }
    runtime
        .library_mutations
        .set_track_favorite(&id, favorite)
        .map_err(store_error)?;

    let json = serde_json::json!({
        "track_id": track_id,
        "favorite": favorite,
    });
    let mut table = Table::new();
    table.push("Track id", track_id.to_string());
    table.push("Favorite", favorite.to_string());
    Ok(Report::new(table.lines(), json))
}

/// `library clear --force`: clear the catalogued collection.
///
/// The clear needs `--force`: it deletes every catalogued track, album and
/// artist from the Application Store, and a destructive wipe never happens by
/// accident. The store wipe and the Library Path module's collection-data
/// reset are the pair the GUI's own clear makes, in that order.
fn clear(runtime: &mut AppRuntime, force: bool) -> CommandResult {
    if !force {
        return Err(CliError::new(
            "refusing to clear the library: pass --force to delete every catalogued track, \
             album and artist from the Application Store (the files on disk are not touched)",
        ));
    }

    let removed = {
        let removed = runtime
            .library_mutations
            .clear_library()
            .map_err(store_error)?;
        runtime
            .library
            .lock_or_recover()
            .library_paths
            .clear_collection_data();
        removed
    };

    let json = serde_json::json!({
        "removed_tracks": removed,
    });
    let mut table = Table::new();
    table.push("Removed tracks", removed.to_string());
    Ok(Report::new(table.lines(), json))
}

/// `library rebuild-path-keys`: recompute the indexed path keys of every
/// catalogued track.
fn rebuild_path_keys(runtime: &mut AppRuntime) -> CommandResult {
    let rebuilt = runtime
        .library_mutations
        .rebuild_track_path_keys()
        .map_err(store_error)?;

    let json = serde_json::json!({
        "rebuilt": rebuilt,
    });
    let mut table = Table::new();
    table.push("Rebuilt", rebuilt.to_string());
    Ok(Report::new(table.lines(), json))
}

/// A store failure, rendered as its English dictionary sentence.
fn store_error(error: StoreError) -> CliError {
    CliError::new(messages::render(&error.to_detail()).text)
}
