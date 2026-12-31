//! Cached synthetic fixtures under `<workspace>/.scratch/perf/fixtures`.
//!
//! Each fixture directory carries a JSON marker; a matching marker reuses the
//! fixture, and a missing or mismatched marker rebuilds into a temp directory
//! before renaming it into place. Fixture audio is valid PCM WAV in the same
//! synthetic track layout the query fixtures assume:
//! `tracks=N` means `N/200` artists, 10 albums per artist, 20 tracks per
//! album, with the same 16 genre labels (one semicolon-separated) as the
//! throwaway scale bench.
//!
//! The metadata suite's `tagged_art_300k` variant writes a 300,000-byte
//! pseudo-JPEG cover into every file. At `core`/`full` sizes (5,000 files)
//! that is about 1.5 GB of generated fixture files and is only produced when
//! the metadata suite is explicitly requested.

use riff_infra::filesystem::AudioFileScanner;
use riff_infra::store::SqliteStore;
use riff_persistence::store::{
    LibraryMutationStore, LibraryQueryStore, ScanOptions, StoreChanged, TrackListOrder,
};
use riff_persistence::track::{Track, TrackId, TrackMetadata};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::model::{FIXTURE_SCHEMA_VERSION, MetadataVariant};

const FIXTURE_GENERATOR_VERSION: u32 = 1;
pub const TRACKS_PER_ALBUM: usize = 20;
pub const ALBUMS_PER_ARTIST: usize = 10;
pub const TRACKS_PER_ARTIST: usize = TRACKS_PER_ALBUM * ALBUMS_PER_ARTIST;
const GENRES: [&str; 16] = [
    "Rock",
    "Jazz",
    "Pop",
    "Electronic",
    "Hip-Hop",
    "Classical",
    "Folk",
    "Metal",
    "Blues",
    "Soul",
    "Ambient",
    "Indie",
    "Rock; Pop",
    "Soundtrack",
    "Country",
    "Reggae",
];

#[cfg(windows)]
pub const LIBRARY_ROOT: &str = r"C:\music";
#[cfg(not(windows))]
pub const LIBRARY_ROOT: &str = "/music";

static BUILD_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Marker {
    pub schema_version: u32,
    pub kind: String,
    pub count: usize,
    pub variant: Option<String>,
    pub generator_version: u32,
}

impl Marker {
    pub fn new(kind: &str, count: usize, variant: Option<&str>) -> Self {
        Self {
            schema_version: FIXTURE_SCHEMA_VERSION,
            kind: kind.to_string(),
            count,
            variant: variant.map(str::to_string),
            generator_version: FIXTURE_GENERATOR_VERSION,
        }
    }
}

pub struct Workspace {
    pub fixtures: PathBuf,
    pub results: PathBuf,
    pub tmp: PathBuf,
}

pub fn workspace_root() -> Result<PathBuf, String> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| "cannot resolve the workspace root from CARGO_MANIFEST_DIR".to_string())
}

impl Workspace {
    pub fn discover(
        work_dir: Option<PathBuf>,
        results_dir: Option<PathBuf>,
    ) -> Result<Self, String> {
        let default_work = workspace_root()?.join(".scratch").join("perf");
        let work_dir = work_dir.unwrap_or(default_work);
        let results_dir = results_dir.unwrap_or_else(|| work_dir.join("results"));
        let fixtures_dir = work_dir.join("fixtures");
        let tmp_dir = work_dir.join("tmp");
        for dir in [&fixtures_dir, &results_dir, &tmp_dir] {
            std::fs::create_dir_all(dir)
                .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
        }
        Ok(Self {
            fixtures: fixtures_dir,
            results: results_dir,
            tmp: tmp_dir,
        })
    }

    pub fn scratch_dir(&self, prefix: &str) -> Result<tempfile::TempDir, String> {
        tempfile::Builder::new()
            .prefix(prefix)
            .tempdir_in(&self.tmp)
            .map_err(|error| format!("cannot create a scratch directory: {error}"))
    }

    pub fn ensure_scan_fixture(&self, count: usize) -> Result<ScanFixture, String> {
        let marker = Marker::new("scan", count, None);
        let dir = self.ensure_fixture(&format!("scan-files-{count}"), &marker, |tmp| {
            let root = tmp.join("library");
            create_fixture(&root, count)
        })?;
        Ok(ScanFixture {
            root: dir.join("library"),
        })
    }

    pub fn ensure_metadata_fixture(
        &self,
        count: usize,
        variant: MetadataVariant,
    ) -> Result<ScanFixture, String> {
        let marker = Marker::new("metadata", count, Some(variant.as_str()));
        let name = format!("metadata-files-{count}-{}", variant.as_str());
        let dir = self.ensure_fixture(&name, &marker, |tmp| {
            let root = tmp.join("library");
            generate_metadata_fixture(&root, count, variant)
        })?;
        Ok(ScanFixture {
            root: dir.join("library"),
        })
    }

    pub fn ensure_query_fixture(&self, count: usize) -> Result<QueryFixture, String> {
        let marker = Marker::new("query", count, None);
        let name = format!("query-tracks-{count}");
        let dir = self.ensure_fixture(&name, &marker, |tmp| seed_query_fixture(tmp, count))?;
        Ok(QueryFixture {
            db_path: dir.join("library.sqlite3"),
            count,
        })
    }

    pub fn ensure_fixture_cached(
        &self,
        name: &str,
        marker: &Marker,
        build: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<PathBuf, String> {
        self.ensure_fixture(name, marker, build)
    }

    fn ensure_fixture(
        &self,
        name: &str,
        marker: &Marker,
        build: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<PathBuf, String> {
        let destination = self.fixtures.join(name);
        let marker_path = destination.join("marker.json");
        if read_marker(&marker_path).as_ref() == Some(marker) {
            return Ok(destination);
        }
        if destination.exists() {
            eprintln!(
                "# fixture {} has no matching marker; rebuilding",
                destination.display()
            );
            std::fs::remove_dir_all(&destination).map_err(|error| {
                format!(
                    "cannot remove the stale fixture {}: {error}",
                    destination.display()
                )
            })?;
        } else {
            eprintln!("# generating fixture {}", destination.display());
        }
        let build_start = Instant::now();
        let temporary = self.fixtures.join(format!(
            ".building-{name}-{}-{}",
            std::process::id(),
            BUILD_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        if temporary.exists() {
            std::fs::remove_dir_all(&temporary)
                .map_err(|error| format!("cannot clean {}: {error}", temporary.display()))?;
        }
        std::fs::create_dir_all(&temporary)
            .map_err(|error| format!("cannot create {}: {error}", temporary.display()))?;
        let outcome = build(&temporary);
        if let Err(error) = outcome {
            let _ = std::fs::remove_dir_all(&temporary);
            return Err(error);
        }
        let marker_json = serde_json::to_vec_pretty(marker)
            .map_err(|error| format!("cannot serialize the fixture marker: {error}"))?;
        if let Err(error) = std::fs::write(temporary.join("marker.json"), marker_json) {
            let _ = std::fs::remove_dir_all(&temporary);
            return Err(format!("cannot write the fixture marker: {error}"));
        }
        if let Err(error) = std::fs::rename(&temporary, &destination) {
            let _ = std::fs::remove_dir_all(&temporary);
            return Err(format!(
                "cannot move the built fixture into {}: {error}",
                destination.display()
            ));
        }
        eprintln!(
            "# fixture {} ready in {:.1}s",
            destination.display(),
            build_start.elapsed().as_secs_f64()
        );
        Ok(destination)
    }
}

pub struct ScanFixture {
    pub root: PathBuf,
}

pub struct QueryFixture {
    pub db_path: PathBuf,
    pub count: usize,
}

fn read_marker(path: &Path) -> Option<Marker> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Bytes on disk for a store database plus its WAL file. Missing files count
/// as zero, so this is safe before the store has written anything.
pub fn database_bytes(db_path: &Path) -> u64 {
    let mut total = std::fs::metadata(db_path).map_or(0, |metadata| metadata.len());
    let mut wal = db_path.as_os_str().to_os_string();
    wal.push("-wal");
    total = total
        .saturating_add(std::fs::metadata(Path::new(&wal)).map_or(0, |metadata| metadata.len()));
    total
}

/// Open and migrate the Application Store at `db_path` for one benchmark
/// sample, dropping the change-notice receiver the harness has no inbox for.
pub fn open_store(db_path: &Path) -> Result<SqliteStore, String> {
    let (changes_tx, changes_rx) = crossbeam_channel::unbounded::<StoreChanged>();
    let store = SqliteStore::open_and_migrate(db_path, changes_tx)
        .map_err(|error| format!("cannot open {}: {error}", db_path.display()))?;
    drop(changes_rx);
    Ok(store)
}

pub fn artist_name(index: usize) -> String {
    format!("Artist {index:04}")
}

pub fn album_title(index: usize) -> String {
    format!("Album {index:02}")
}

pub fn album_dir(root: &Path, index: usize) -> PathBuf {
    root.join(artist_name(index / TRACKS_PER_ARTIST))
        .join(album_title((index / TRACKS_PER_ALBUM) % ALBUMS_PER_ARTIST))
}

pub fn track_path(root: &Path, index: usize) -> PathBuf {
    album_dir(root, index).join(format!("Song {index:06}.wav"))
}

/// The fingerprint storage fixture's Track path: the same layout as
/// [`track_path`] with an audio extension, so the rows read as a real
/// library's paths.
pub fn fingerprint_track_path(root: &Path, index: usize) -> PathBuf {
    album_dir(root, index).join(format!("Song {index:06}.flac"))
}

/// One synthetic Track at `index` in the fingerprint benchmark layout with
/// the measured `duration` and optional tag `year`.
fn fingerprint_fixture_track_with(
    root: &Path,
    index: usize,
    duration: Duration,
    year: Option<u32>,
) -> Track {
    let path = fingerprint_track_path(root, index);
    let artist = artist_name(index / TRACKS_PER_ARTIST);
    let metadata = TrackMetadata {
        title: Some(format!("Song {index:06}")),
        artist: Some(artist.clone()),
        album: Some(album_title((index / TRACKS_PER_ALBUM) % ALBUMS_PER_ARTIST)),
        album_artist: Some(artist),
        track_number: Some(u32::try_from(index % TRACKS_PER_ALBUM + 1).unwrap_or(1)),
        disc_number: Some(1),
        year,
        ..TrackMetadata::default()
    };
    Track::fresh_scan(
        TrackId::from_path(&path),
        path,
        metadata,
        Some(duration),
        Some(44_100),
        Some(2),
        Some(UNIX_EPOCH + Duration::from_secs(index as u64)),
    )
}

/// The duplicates benchmarks' synthetic ~3-minute Track at `index`.
pub fn duplicate_fixture_track(root: &Path, index: usize) -> Track {
    fingerprint_fixture_track_with(root, index, Duration::from_secs(180), None)
}

/// The fingerprint benchmarks' synthetic 150-second Track at `index`, with
/// a year tag.
pub fn fingerprint_fixture_track(root: &Path, index: usize) -> Track {
    let year = Some(1990 + u32::try_from((index / TRACKS_PER_ALBUM) % 30).unwrap_or(0));
    fingerprint_fixture_track_with(root, index, Duration::from_secs(150), year)
}

pub fn expected_artists(tracks: usize) -> usize {
    tracks / TRACKS_PER_ARTIST
}

pub fn expected_albums(tracks: usize) -> usize {
    tracks / TRACKS_PER_ALBUM
}

pub fn expected_genres() -> usize {
    let mut names = BTreeSet::new();
    for label in GENRES {
        for segment in label.split(';').map(str::trim) {
            if !segment.is_empty() {
                names.insert(segment);
            }
        }
    }
    names.len()
}

pub fn synthetic_track(root: &Path, index: usize) -> Track {
    let path = track_path(root, index);
    let artist = artist_name(index / TRACKS_PER_ARTIST);
    let metadata = TrackMetadata {
        title: Some(format!("Song {index:06}")),
        artist: Some(artist.clone()),
        album: Some(album_title((index / TRACKS_PER_ALBUM) % ALBUMS_PER_ARTIST)),
        album_artist: Some(artist),
        track_number: Some(u32::try_from(index % TRACKS_PER_ALBUM + 1).unwrap_or(1)),
        disc_number: Some(1),
        genre: Some(GENRES[index % GENRES.len()].to_string()),
        year: Some(1990 + u32::try_from((index / TRACKS_PER_ALBUM) % 30).unwrap_or(0)),
        composer: Some(format!("Composer {:03}", index % 300)),
        ..TrackMetadata::default()
    };
    Track::fresh_scan(
        TrackId::from_path(&path),
        path,
        metadata,
        Some(Duration::from_secs(150 + (index % 180) as u64)),
        Some(44_100),
        Some(2),
        Some(UNIX_EPOCH + Duration::from_secs(index as u64)),
    )
}

fn wav_bytes(data_bytes: u32) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(44 + data_bytes as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&8000u32.to_le_bytes());
    bytes.extend_from_slice(&16000u32.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_bytes.to_le_bytes());
    bytes.resize(44 + data_bytes as usize, 0);
    bytes
}

fn create_fixture(root: &Path, count: usize) -> Result<(), String> {
    let wav = wav_bytes(1600);
    let mut last_dir: Option<PathBuf> = None;
    for index in 0..count {
        let dir = album_dir(root, index);
        if last_dir.as_deref() != Some(dir.as_path()) {
            std::fs::create_dir_all(&dir)
                .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
            last_dir = Some(dir);
        }
        let path = track_path(root, index);
        std::fs::write(&path, &wav)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    }
    Ok(())
}

fn generate_metadata_fixture(
    root: &Path,
    count: usize,
    variant: MetadataVariant,
) -> Result<(), String> {
    if !variant.is_tagged() {
        return create_fixture(root, count);
    }
    for index in 0..count {
        write_tagged_wav(root, index, variant.art_bytes())?;
    }
    Ok(())
}

fn write_tagged_wav(root: &Path, index: usize, art_bytes: usize) -> Result<(), String> {
    use lofty::config::WriteOptions;
    use lofty::picture::{MimeType, Picture, PictureType};
    use lofty::prelude::*;
    use lofty::tag::{ItemKey, Tag};

    let path = track_path(root, index);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    std::fs::write(&path, wav_bytes(1600))
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    let tagged = lofty::read_from_path(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let artist = artist_name(index / TRACKS_PER_ARTIST);
    let mut tag = Tag::new(tagged.primary_tag_type());
    tag.set_title(format!("Song {index:06}"));
    tag.set_artist(artist.clone());
    tag.set_album(album_title((index / TRACKS_PER_ALBUM) % ALBUMS_PER_ARTIST));
    tag.insert_text(ItemKey::AlbumArtist, artist);
    tag.set_track(u32::try_from(index % TRACKS_PER_ALBUM + 1).unwrap_or(1));
    tag.set_genre(GENRES[index % GENRES.len()].to_string());
    tag.insert_text(
        ItemKey::RecordingDate,
        (1990 + (index / TRACKS_PER_ALBUM) % 30).to_string(),
    );
    if art_bytes > 0 {
        let mut data = vec![0u8; art_bytes];
        data[..4].copy_from_slice(&[0xFF, 0xD8, 0xFF, 0xE0]);
        let picture = Picture::unchecked(data)
            .pic_type(PictureType::CoverFront)
            .mime_type(MimeType::Jpeg)
            .description("Cover")
            .build();
        tag.push_picture(picture);
    }
    tag.save_to_path(&path, WriteOptions::default())
        .map_err(|error| format!("cannot tag {}: {error}", path.display()))?;
    Ok(())
}

fn seed_query_fixture(dir: &Path, count: usize) -> Result<(), String> {
    let db_path = dir.join("library.sqlite3");
    let (changes_tx, _changes_rx) = crossbeam_channel::unbounded::<StoreChanged>();
    let mut store = SqliteStore::open_and_migrate(&db_path, changes_tx)
        .map_err(|error| format!("cannot open the query fixture store: {error}"))?;
    let root = PathBuf::from(LIBRARY_ROOT);
    let seed_start = Instant::now();
    for chunk_start in (0..count).step_by(1000) {
        let chunk_end = (chunk_start + 1000).min(count);
        let batch: Vec<Track> = (chunk_start..chunk_end)
            .map(|index| synthetic_track(&root, index))
            .collect();
        store
            .apply_scan_batch(&batch)
            .map_err(|error| format!("cannot seed the query fixture store: {error}"))?;
    }
    let total = store
        .tracks_page(TrackListOrder::PathAsc, 0, 0)
        .map_err(|error| format!("cannot count the seeded query fixture: {error}"))?
        .total();
    if total != count {
        return Err(format!(
            "seeded query fixture holds {total} tracks, expected {count}"
        ));
    }
    store
        .with_connection(|connection| {
            connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
            Ok(())
        })
        .map_err(|error| format!("cannot checkpoint the query fixture store: {error}"))?;
    drop(store);
    eprintln!(
        "# seeded {count} query tracks in {:.1}s",
        seed_start.elapsed().as_secs_f64()
    );
    Ok(())
}

/// Walk a scan fixture with the production scanner, for the breakdown cases.
pub fn walk_fixture(root: &Path, expected: usize) -> Result<Vec<PathBuf>, String> {
    let cancel = riff_load_balancer::app::cancel_token::CancelToken::new();
    let scanner = AudioFileScanner::new();
    let budget = riff_load_balancer::app::work_budget::WorkBudget::default();
    let paths = scanner.scan(root, &ScanOptions::default(), &cancel, &budget);
    if paths.len() != expected {
        return Err(format!(
            "fixture walk found {} files under {}, expected {expected}",
            paths.len(),
            root.display()
        ));
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_layout_matches_the_query_boundaries() {
        assert_eq!(expected_artists(2_000), 10);
        assert_eq!(expected_albums(2_000), 100);
        assert_eq!(expected_genres(), 15);
        assert_eq!(track_path(Path::new(LIBRARY_ROOT), 0), {
            let mut path = PathBuf::from(LIBRARY_ROOT);
            path.push("Artist 0000");
            path.push("Album 00");
            path.push("Song 000000.wav");
            path
        });
    }

    #[test]
    fn marker_comparison_includes_the_generator_version() {
        let marker = Marker::new("scan", 10, None);
        assert_eq!(marker, Marker::new("scan", 10, None));
        let mut stale = marker.clone();
        stale.generator_version += 1;
        assert_ne!(marker, stale);
    }
}
