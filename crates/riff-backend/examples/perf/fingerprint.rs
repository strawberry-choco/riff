//! The fingerprint suite: real encoded audio extraction and stored-fingerprint
//! scale, over the production adapter and the production `SQLite` store.
//!
//! * `fingerprint.extract` decodes real FLAC, MP3, and AAC Tracks built from
//!   the committed Gate 0 corpus fixtures, through `ChromaprintFingerprinter`
//!   (the same adapter the Fingerprint Pass worker uses), and verifies every
//!   fingerprint succeeds, has the expected shape, and round-trips through
//!   compression.
//! * `fingerprint.storage` populates the production `track_fingerprints`
//!   table through `apply_fingerprint_batch` (migration 25, DELETE+INSERT
//!   rows) at 10,000 and 50,000 Tracks and measures the compressed bytes per
//!   Track and the actual `riff.sqlite3` growth after a WAL checkpoint, read
//!   from the file.

use crate::fixture::{Workspace, database_bytes};
use crate::model::{Case, CaseKind, FingerprintKind, Measurement, Profile, measure_case};
use riff_infra::audio::ChromaprintFingerprinter;
use riff_infra::audio::fingerprinter::CURRENT_ALGORITHM_VERSION;
use riff_infra::store::SqliteStore;
use riff_library::app::traits::{AudioFingerprinter, FingerprintOutcome};
use riff_persistence::fingerprint::{
    FingerprintMutationStore, FingerprintQueryStore, FingerprintStatus, FingerprintWrite,
};
use riff_persistence::store::{LibraryMutationStore, StoreChanged};
use riff_persistence::track::{Track, TrackId, TrackMetadata};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How many rounds of the three corpus Tracks one extract sample runs. Each
/// round fingerprints the 15 s FLAC, MP3 320, and AAC fixtures (45 s of
/// audio); eight rounds per sample give 24 Tracks / 360 s of audio so the
/// adapter's per-file setup is a small share of the measured decode.
pub const EXTRACT_ROUNDS: usize = 8;
/// The corpus files that become the extract fixture Tracks, one per codec
/// family: FLAC, MP3 320, and AAC in M4A.
pub const EXTRACT_SOURCES: [(&str, &str); 3] = [
    ("track_flac", "main.flac"),
    ("track_mp3", "main_mp3_320.mp3"),
    ("track_aac", "main_aac.m4a"),
];
/// Rows per `apply_fingerprint_batch` call when populating the storage store.
const STORAGE_BATCH_SIZE: usize = 1000;

const EXTRACT_NOTES: &str = "real FLAC/MP3/AAC Tracks from the committed Gate 0 corpus, 8 rounds per sample (24 Tracks, 360 s of audio); one untimed round warmed the OS file cache; each sample fingerprints every Track and verifies shape and compressed round-trip";
const STORAGE_NOTES: &str = "production SqliteStore with migration 25; rows inserted through apply_fingerprint_batch in batches of 1000 with BLOBs computed from the Gate 0 corpus; each sample uses a fresh DB, then PRAGMA wal_checkpoint(TRUNCATE) before the on-disk size read";

fn corpus_audio_dir() -> Result<PathBuf, String> {
    let root = crate::fixture::workspace_root()?;
    let dir = root
        .join("tests")
        .join("fixtures")
        .join("duplicate-detection")
        .join("audio");
    if !dir.is_dir() {
        return Err(format!("the Gate 0 corpus is missing at {}", dir.display()));
    }
    Ok(dir)
}

/// Ensure the cached extract fixture: one directory holding copies of the
/// three encoded corpus Tracks (FLAC, MP3 320, AAC in M4A). The files are
/// copied byte-for-byte — container formats do not concatenate cleanly.
fn ensure_extract_fixture(workspace: &Workspace) -> Result<PathBuf, String> {
    let corpus = corpus_audio_dir()?;
    let marker = crate::fixture::Marker::new("fingerprint-extract", EXTRACT_SOURCES.len(), None);
    let dir = workspace.ensure_fixture_cached(
        &format!(
            "fingerprint-extract-{}-r{}",
            EXTRACT_SOURCES.len(),
            EXTRACT_ROUNDS
        ),
        &marker,
        |tmp| {
            let root = tmp.join("library");
            std::fs::create_dir_all(&root)
                .map_err(|error| format!("cannot create {}: {error}", root.display()))?;
            for (stem, source) in EXTRACT_SOURCES {
                let extension = Path::new(source)
                    .extension()
                    .and_then(std::ffi::OsStr::to_str)
                    .unwrap_or("bin");
                let path = root.join(format!("{stem}.{extension}"));
                std::fs::copy(corpus.join(source), &path)
                    .map_err(|error| format!("cannot copy corpus file {source}: {error}"))?;
            }
            Ok(())
        },
    )?;
    Ok(dir.join("library"))
}

fn extract_trial(fingerprinter: ChromaprintFingerprinter, paths: &[PathBuf]) -> Result<(), String> {
    for _ in 0..EXTRACT_ROUNDS {
        for path in paths {
            let outcome = fingerprinter
                .fingerprint_track(path)
                .map_err(|error| format!("fingerprint failed for {}: {error}", path.display()))?;
            let FingerprintOutcome::Ready(fp) = outcome else {
                return Err(format!("{} did not fingerprint as ready", path.display()));
            };
            if fp.algorithm_version != CURRENT_ALGORITHM_VERSION {
                return Err(format!(
                    "{} carried algorithm version {}, expected {CURRENT_ALGORITHM_VERSION}",
                    path.display(),
                    fp.algorithm_version
                ));
            }
            // The 15 s corpus fixtures produce 100 raw sub-fingerprints and
            // 299-301 compressed bytes; reject an empty or truncated result.
            if fp.raw.len() < 90 {
                return Err(format!(
                    "{} produced {} raw sub-fingerprints, expected at least 90",
                    path.display(),
                    fp.raw.len()
                ));
            }
            if fp.duration < Duration::from_secs(14) {
                return Err(format!(
                    "{} measured {:.1}s, expected at least 14s",
                    path.display(),
                    fp.duration.as_secs_f64()
                ));
            }
            if fp.compressed.len() >= fp.raw.len() * 4 {
                return Err(format!(
                    "{} compressed {} bytes from {} raw hashes, not compressed",
                    path.display(),
                    fp.compressed.len(),
                    fp.raw.len()
                ));
            }
            let decoded = fingerprinter
                .decompress_fingerprint(&fp.compressed)
                .map_err(|error| {
                    format!("{} compressed round-trip failed: {error}", path.display())
                })?;
            if decoded != fp.raw {
                return Err(format!(
                    "{} compressed bytes did not round-trip to the raw sequence",
                    path.display()
                ));
            }
        }
    }
    Ok(())
}

#[allow(clippy::cast_precision_loss)]
fn measure_extract(workspace: &Workspace, case: &Case, runs: usize) -> Result<Measurement, String> {
    let root = ensure_extract_fixture(workspace)?;
    let mut paths: Vec<PathBuf> = EXTRACT_SOURCES
        .iter()
        .map(|(stem, source)| {
            let extension = Path::new(source)
                .extension()
                .and_then(std::ffi::OsStr::to_str)
                .unwrap_or("bin");
            root.join(format!("{stem}.{extension}"))
        })
        .collect();
    paths.sort();
    let fingerprinter = ChromaprintFingerprinter::new();
    // One untimed pass warms the OS file cache; the notes say so.
    extract_trial(fingerprinter, &paths)?;

    let tracks_per_sample = paths.len() * EXTRACT_ROUNDS;
    let work = Some(u64::try_from(tracks_per_sample).unwrap_or(u64::MAX));
    let mut measurement = measure_case(case, runs, work, Some("tracks"), EXTRACT_NOTES, || {
        extract_trial(fingerprinter, &paths)
    });

    // Record seconds/Track and real-time factor in the notes from the median
    // sample, plus the compressed and raw shape observed on a fresh pass.
    let seconds_per_track = measurement.median_ns as f64 / 1e9 / tracks_per_sample as f64;
    let mut audio_per_round = 0.0_f64;
    let mut raw_hashes = 0usize;
    let mut compressed_bytes = 0usize;
    for path in &paths {
        match fingerprinter.fingerprint_track(path) {
            Ok(FingerprintOutcome::Ready(fp)) => {
                audio_per_round += fp.duration.as_secs_f64();
                raw_hashes += fp.raw.len();
                compressed_bytes += fp.compressed.len();
            }
            Ok(other) => {
                return Err(format!(
                    "{} verified earlier but now answered {other:?}",
                    path.display()
                ));
            }
            Err(error) => {
                return Err(format!("{} re-check failed: {error}", path.display()));
            }
        }
    }
    let total_audio_secs = audio_per_round * EXTRACT_ROUNDS as f64;
    let rt_factor = total_audio_secs / (measurement.median_ns as f64 / 1e9);
    measurement.notes = format!(
        "{EXTRACT_NOTES}; tracks={tracks_per_sample} formats=flac,mp3,aac; audio={total_audio_secs:.1}s; raw_hashes_per_round={raw_hashes}; compressed_bytes_per_round={compressed_bytes}; median_seconds_per_track={seconds_per_track:.4}; realtime_factor={rt_factor:.1}x"
    );
    Ok(measurement)
}

fn open_store(db_path: &Path) -> Result<SqliteStore, String> {
    let (changes_tx, changes_rx) = crossbeam_channel::unbounded::<StoreChanged>();
    let store = SqliteStore::open_and_migrate(db_path, changes_tx)
        .map_err(|error| format!("cannot open {}: {error}", db_path.display()))?;
    drop(changes_rx);
    Ok(store)
}

fn checkpoint(store: &SqliteStore) -> Result<(), String> {
    store
        .with_connection(|conn| conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)"))
        .map_err(|error| format!("cannot checkpoint the storage store: {error}"))
}

/// Compute the fixture fingerprints once per process: the compressed BLOBs
/// from every ready Gate 0 corpus fixture (FLAC, MP3, AAC), cycled across the
/// synthetic Tracks.
type FixtureBlob = (Vec<u8>, Option<i64>);

fn compute_fixture_blobs() -> Result<Vec<FixtureBlob>, String> {
    let corpus = corpus_audio_dir()?;
    let fingerprinter = ChromaprintFingerprinter::new();
    let mut blobs = Vec::new();
    for name in [
        "main.flac",
        "main_master.flac",
        "live.flac",
        "unrelated_a.flac",
        "unrelated_b.flac",
        "main_mp3_320.mp3",
        "main_mp3_128.mp3",
        "main_aac.m4a",
    ] {
        let path = corpus.join(name);
        match fingerprinter
            .fingerprint_track(&path)
            .map_err(|error| format!("cannot fingerprint corpus file {name}: {error}"))?
        {
            FingerprintOutcome::Ready(fp) => {
                blobs.push((
                    fp.compressed,
                    Some(fp.duration.as_nanos().try_into().unwrap_or(i64::MAX)),
                ));
            }
            FingerprintOutcome::TooShort { .. } | FingerprintOutcome::Unreadable { .. } => {
                return Err(format!("corpus file {name} is not ready"));
            }
        }
    }
    Ok(blobs)
}

/// One storage sample: a fresh store, `count` Tracks seeded untimed, their
/// fingerprint rows committed through the production batch path, a
/// checkpoint, and the actual file sizes.
struct StorageSample {
    /// The database size after the fingerprint rows committed and checkpointed.
    bytes: u64,
    /// Growth over the tracks-only baseline after the same checkpoint.
    growth: u64,
    /// Actual stored compressed fingerprint bytes (`SUM(length(fingerprint))`).
    total_blob_bytes: u64,
    /// Time spent committing the fingerprint batches and checkpointing.
    elapsed_ns: u64,
}

fn storage_trial(
    workspace: &Workspace,
    count: usize,
    blobs: &[FixtureBlob],
) -> Result<StorageSample, String> {
    let dir = workspace.scratch_dir("perf-fingerprint-storage-")?;
    let db_path = dir.path().join("riff.sqlite3");
    let mut store = open_store(&db_path)?;
    let root = PathBuf::from(crate::fixture::LIBRARY_ROOT);

    // Seed the Tracks the fingerprint rows reference, then take the
    // tracks-only baseline after a checkpoint so growth isolates the
    // fingerprint rows (and their indexes) measured from the file.
    for chunk_start in (0..count).step_by(STORAGE_BATCH_SIZE) {
        let chunk_end = (chunk_start + STORAGE_BATCH_SIZE).min(count);
        let tracks: Vec<Track> = (chunk_start..chunk_end)
            .map(|index| fingerprint_fixture_track(&root, index))
            .collect();
        store
            .apply_scan_batch(&tracks)
            .map_err(|error| format!("cannot seed storage Tracks: {error}"))?;
    }
    checkpoint(&store)?;
    let baseline_bytes = database_bytes(&db_path);

    let start = Instant::now();
    for batch_start in (0..count).step_by(crate::fingerprint::STORAGE_BATCH_SIZE) {
        let batch_end = (batch_start + crate::fingerprint::STORAGE_BATCH_SIZE).min(count);
        let writes: Vec<FingerprintWrite> = (batch_start..batch_end)
            .map(|index| {
                let (blob, duration_nanos) = &blobs[index % blobs.len()];
                FingerprintWrite {
                    path: TrackId::from_path(&crate::fixture::fingerprint_track_path(&root, index)),
                    algorithm_version: CURRENT_ALGORITHM_VERSION,
                    duration_nanos: *duration_nanos,
                    source_len: 100_000,
                    source_mtime_nanos: Some(1_700_000_000_000_000_000),
                    status: FingerprintStatus::Ready,
                    fingerprint: Some(blob.clone()),
                    error: None,
                }
            })
            .collect();
        store
            .apply_fingerprint_batch(&writes)
            .map_err(|error| format!("cannot commit fingerprint batch: {error}"))?;
    }
    checkpoint(&store)?;
    let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);

    // Verify the row count through the production read port and the actual
    // stored BLOB bytes from the database itself.
    let metadata = store
        .all_fingerprint_metadata()
        .map_err(|error| format!("cannot read stored fingerprint metadata: {error}"))?;
    if metadata.len() != count {
        return Err(format!(
            "storage store holds {} fingerprint rows, expected {count}",
            metadata.len()
        ));
    }
    let ready = metadata
        .iter()
        .filter(|row| {
            row.status == FingerprintStatus::Ready
                && row.algorithm_version == CURRENT_ALGORITHM_VERSION
        })
        .count();
    if ready != count {
        return Err(format!(
            "storage store holds {ready} ready rows, expected {count}"
        ));
    }
    let (rows, total_blob_bytes): (i64, i64) = store
        .with_connection(|conn| {
            conn.query_row(
                "SELECT COUNT(*), COALESCE(SUM(length(fingerprint)), 0) FROM track_fingerprints",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        })
        .map_err(|error| format!("cannot read stored fingerprint sizes: {error}"))?;
    if usize::try_from(rows).ok() != Some(count) {
        return Err(format!(
            "track_fingerprints holds {rows} rows, expected {count}"
        ));
    }
    let expected_blob_bytes: u64 = (0..count)
        .map(|index| blobs[index % blobs.len()].0.len() as u64)
        .sum();
    let total_blob_bytes = u64::try_from(total_blob_bytes).unwrap_or(0);
    if total_blob_bytes != expected_blob_bytes {
        return Err(format!(
            "track_fingerprints holds {total_blob_bytes} BLOB bytes, expected {expected_blob_bytes}"
        ));
    }

    let bytes = database_bytes(&db_path);
    let growth = bytes.saturating_sub(baseline_bytes);
    if growth == 0 {
        return Err(format!(
            "populating {count} fingerprints did not grow the database file"
        ));
    }
    drop(store);
    Ok(StorageSample {
        bytes,
        growth,
        total_blob_bytes,
        elapsed_ns,
    })
}

fn measure_storage(
    workspace: &Workspace,
    case: &Case,
    count: usize,
    runs: usize,
) -> Result<Measurement, String> {
    let blobs = compute_fixture_blobs()?;
    let mut samples = Vec::with_capacity(runs);
    let mut errors = 0usize;
    let mut last: Option<StorageSample> = None;
    for _ in 0..runs {
        match storage_trial(workspace, count, &blobs) {
            Ok(sample) => {
                samples.push(sample.elapsed_ns);
                last = Some(sample);
            }
            Err(error) => {
                errors += 1;
                eprintln!("# {} trial failed: {error}", case.id);
            }
        }
    }
    let work = Some(u64::try_from(count).unwrap_or(u64::MAX));
    let mut measurement = Measurement::from_samples(
        case,
        samples,
        errors,
        runs,
        work,
        Some("tracks"),
        STORAGE_NOTES,
    );
    if let Some(sample) = last {
        let compressed_per_track = if count > 0 {
            sample.total_blob_bytes / count as u64
        } else {
            0
        };
        let growth_per_track = if count > 0 {
            sample.growth / count as u64
        } else {
            0
        };
        measurement.result_bytes = Some(sample.bytes);
        measurement.notes = format!(
            "{STORAGE_NOTES}; tracks={count}; compressed_bytes_per_track={compressed_per_track}; db_growth_bytes={}; db_growth_bytes_per_track={growth_per_track}; total_db_bytes={}; fixture_blobs={}",
            sample.growth,
            sample.bytes,
            blobs.len()
        );
    }
    Ok(measurement)
}

pub fn run_fingerprint_suite(
    _profile: Profile,
    cases: &[Case],
    runs: usize,
    workspace: &Workspace,
) -> Result<Vec<Measurement>, String> {
    let mut measurements = Vec::with_capacity(cases.len());
    for case in cases {
        let CaseKind::Fingerprint(kind) = case.kind else {
            return Err(format!(
                "{} does not belong to the fingerprint suite",
                case.id
            ));
        };
        let measurement = match kind {
            FingerprintKind::Extract => measure_extract(workspace, case, runs)?,
            FingerprintKind::Storage { tracks } => measure_storage(workspace, case, tracks, runs)?,
        };
        measurements.push(measurement);
    }
    Ok(measurements)
}

/// A synthetic Track at `index` in the storage layout: the same `tracks` row
/// shape the query fixture uses, with a fingerprint path.
fn fingerprint_fixture_track(root: &Path, index: usize) -> Track {
    let path = crate::fixture::fingerprint_track_path(root, index);
    let artist = crate::fixture::artist_name(index / crate::fixture::TRACKS_PER_ARTIST);
    let metadata = TrackMetadata {
        title: Some(format!("Song {index:06}")),
        artist: Some(artist.clone()),
        album: Some(crate::fixture::album_title(
            (index / crate::fixture::TRACKS_PER_ALBUM) % crate::fixture::ALBUMS_PER_ARTIST,
        )),
        album_artist: Some(artist),
        track_number: Some(
            u32::try_from(index % crate::fixture::TRACKS_PER_ALBUM + 1).unwrap_or(1),
        ),
        disc_number: Some(1),
        year: Some(
            1990 + u32::try_from((index / crate::fixture::TRACKS_PER_ALBUM) % 30).unwrap_or(0),
        ),
        ..TrackMetadata::default()
    };
    Track::fresh_scan(
        TrackId::from_path(&path),
        path,
        metadata,
        Some(Duration::from_secs(150)),
        Some(44_100),
        Some(2),
        Some(std::time::UNIX_EPOCH + Duration::from_secs(index as u64)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_fixture_has_one_track_per_codec_family() {
        assert_eq!(EXTRACT_SOURCES.len(), 3);
        let extensions: Vec<&str> = EXTRACT_SOURCES
            .iter()
            .map(|(_, source)| Path::new(source).extension().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(extensions, vec!["flac", "mp3", "m4a"]);
    }
}
