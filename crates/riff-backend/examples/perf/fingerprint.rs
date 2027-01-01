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

//! * `fingerprint.extract.long` times the production adapter three times over
//!   the cached ~3-minute WAV assembled from the Gate 0 corpus recordings, so
//!   throughput is measured at a realistic track length.
//! * `fingerprint.pass` runs the production `FingerprintPass::run` end to end
//!   (selection, parallel extraction under the shared `WorkBudget`, 10-row
//!   durable commits, and matching) over a cached library of real corpus
//!   audio with explicit seeded duplicate groups, and verifies the report,
//!   the stored rows, and the committed duplicate edges exactly.

use crate::counters::{CountingFingerprintMutationStore, CountingFingerprintQueryStore};
use crate::fixture::{
    FixtureMarker, Workspace, database_bytes, fingerprint_fixture_track, open_store,
};
use crate::model::{Case, CaseKind, FingerprintKind, Measurement, Profile, measure_case};
use riff_infra::audio::ChromaprintFingerprinter;
use riff_infra::audio::fingerprinter::CURRENT_ALGORITHM_VERSION;
use riff_infra::store::SqliteStore;
use riff_library::app::fingerprint_pass::{FingerprintPass, file_source_stamp};
use riff_library::app::traits::{AudioFingerprinter, FingerprintOutcome};
use riff_library::infra::ports::AlwaysAvailable;
use riff_load_balancer::app::cancel_token::CancelToken;
use riff_load_balancer::app::work_budget::WorkBudget;
use riff_persistence::fingerprint::{
    FingerprintMutationStore, FingerprintQueryStore, FingerprintStatus, FingerprintWrite,
};
use riff_persistence::store::{LibraryMutationStore, LibraryQueryStore};
use riff_persistence::track::{Track, TrackId, TrackMetadata};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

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

/// The corpus recordings concatenated into the ~3-minute WAV, in order: the
/// ready recordings of the Gate 0 corpus, repeated to 180 s.
const THREE_MINUTE_SOURCES: [&str; 5] = [
    "main.flac",
    "main_master.flac",
    "live.flac",
    "unrelated_a.flac",
    "unrelated_b.flac",
];
/// Target length of the assembled ~3-minute WAV.
pub const THREE_MINUTE_SECONDS: u64 = 180;
/// Analyses of the cached WAV one `fingerprint.extract.long` sample times.
pub const EXTRACT_LONG_ROUNDS: usize = 3;
/// The marker kind of the cached 3-minute WAV fixture.
const EXTRACT_LONG_KIND: &str = "fingerprint-extract-long";
/// The marker variant: names the corpus sources the WAV is assembled from.
const EXTRACT_LONG_VARIANT: &str = "main-master-live-unrelated-a-b";
/// Acceptable measured duration of the 3-minute WAV, in seconds: the
/// verification says "approximately 180 s".
const EXTRACT_LONG_MIN_SECONDS: f64 = 170.0;
const EXTRACT_LONG_MAX_SECONDS: f64 = 190.0;
/// Acceptable raw sub-fingerprint count of the 3-minute WAV: chromaprint emits
/// about 8.08 hashes per second, so 180 s is about 1,450; the range is ±5 %
/// around the measured value.
const EXTRACT_LONG_RAW_HASHES: (usize, usize) = (1_378, 1_522);

const EXTRACT_NOTES: &str = "real FLAC/MP3/AAC Tracks from the committed Gate 0 corpus, 8 rounds per sample (24 Tracks, 360 s of audio); one untimed round warmed the OS file cache; each sample fingerprints every Track and verifies shape and compressed round-trip";
const STORAGE_NOTES: &str = "production SqliteStore with migration 25; rows inserted through apply_fingerprint_batch in batches of 1000 with the compressed fingerprint of one 3-minute WAV built from the Gate 0 corpus recordings; each sample uses a fresh DB, then PRAGMA wal_checkpoint(TRUNCATE) before the on-disk size read";
const EXTRACT_LONG_NOTES: &str = "one cached 3-minute WAV assembled from the committed Gate 0 corpus recordings (main.flac, main_master.flac, live.flac, unrelated_a.flac, unrelated_b.flac), fingerprinted 3 times per sample through the production ChromaprintFingerprinter; one untimed extraction warmed the OS file cache; every extraction is verified Ready with a ~180 s duration, a 3-minute hash shape, compressed bytes below raw*4, and an exact compressed round-trip";
const PASS_NOTES: &str = "production FingerprintPass::run over a cached Tracks-only SqliteStore fixture: real short WAV Tracks (distinct spliced non-duplicate corpus recordings plus seeded duplicate groups, every 100th Track, that each copy the same reference recording family: main.flac, main_mp3_320.mp3, main_mp3_128.mp3, main_aac.m4a, main_master.flac), so the exact expected edge set is the complete pairwise clique over all seeded Tracks and no bulk Track participates; each sample copies the fixture store into a scratch dir and times selection, parallel extraction under the shared WorkBudget, 10-row durable commits, and matching with the real ChromaprintFingerprinter, real source stamps, and real store ports; one untimed warmup pass ran before the timed samples; every report count, stored row, and committed duplicate edge is verified exactly";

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

fn checkpoint(store: &SqliteStore) -> Result<(), String> {
    store
        .with_connection(|conn| conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)"))
        .map_err(|error| format!("cannot checkpoint the storage store: {error}"))
}

/// The compressed fixture fingerprint and its measured duration in nanos.
type FixtureBlob = (Vec<u8>, Option<i64>);

/// The sample shape of one decoded corpus recording: interleaved 16-bit PCM
/// plus the stream geometry.
struct DecodedRecording {
    sample_rate: u32,
    channels: u16,
    samples: Vec<i16>,
}

/// Decode one committed corpus recording through the production decoder into
/// interleaved 16-bit PCM.
fn decode_corpus_recording(corpus: &Path, name: &str) -> Result<DecodedRecording, String> {
    use riff_infra::audio::SymphoniaDecoder;

    let path = corpus.join(name);
    let mut decoder = SymphoniaDecoder::new();
    let format = decoder
        .open(&path)
        .map_err(|error| format!("cannot decode corpus file {name}: {error}"))?;
    let sample_rate = format.sample_rate;
    let channels = format.channels.max(1);
    let mut samples: Vec<i16> = Vec::new();
    let mut chunk = vec![0.0_f32; 8192 * usize::from(channels)];
    loop {
        let written = decoder
            .next_frames(&mut chunk)
            .map_err(|error| format!("cannot decode corpus file {name}: {error}"))?;
        if written == 0 {
            break;
        }
        for &sample in &chunk[..written] {
            #[allow(clippy::cast_possible_truncation)]
            let pcm = (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
            samples.push(pcm);
        }
    }
    Ok(DecodedRecording {
        sample_rate,
        channels,
        samples,
    })
}

/// Concatenate the committed corpus recordings (in `THREE_MINUTE_SOURCES`
/// order) and repeat them to `seconds` of interleaved 16-bit PCM. The
/// concatenated audio is never committed.
fn assemble_corpus_wav(seconds: u64) -> Result<(u32, u16, Vec<i16>), String> {
    let corpus = corpus_audio_dir()?;
    let mut interleaved: Vec<i16> = Vec::new();
    let mut sample_rate = 0u32;
    let mut channels = 0u16;
    for name in THREE_MINUTE_SOURCES {
        let recording = decode_corpus_recording(&corpus, name)?;
        if sample_rate == 0 {
            sample_rate = recording.sample_rate;
            channels = recording.channels;
        } else if recording.sample_rate != sample_rate || recording.channels != channels {
            return Err(format!(
                "corpus file {name} has a different sample shape; cannot concatenate"
            ));
        }
        interleaved.extend_from_slice(&recording.samples);
    }
    let frames_per_source = interleaved.len() / usize::from(channels);
    let target_frames = usize::try_from(sample_rate).unwrap_or(44_100)
        * usize::try_from(seconds).unwrap_or(usize::MAX);
    if frames_per_source == 0 {
        return Err("the corpus recordings decoded to no audio".to_string());
    }
    let mut wav_frames: Vec<i16> = Vec::with_capacity(target_frames * usize::from(channels));
    while wav_frames.len() / usize::from(channels) < target_frames {
        wav_frames.extend_from_slice(&interleaved);
    }
    let keep = target_frames * usize::from(channels);
    wav_frames.truncate(keep);
    Ok((sample_rate, channels, wav_frames))
}

/// Verify one extraction of the ~3-minute WAV: `Ready`, ~180 s measured
/// duration, a 3-minute raw-hash shape, compressed bytes below `raw * 4`, and
/// an exact compressed round-trip to the raw sequence.
fn verify_three_minute_extraction(
    fingerprinter: ChromaprintFingerprinter,
    fp: &riff_library::app::traits::TrackFingerprint,
    label: &str,
) -> Result<(), String> {
    if fp.algorithm_version != CURRENT_ALGORITHM_VERSION {
        return Err(format!(
            "{label} carried algorithm version {}, expected {CURRENT_ALGORITHM_VERSION}",
            fp.algorithm_version
        ));
    }
    let seconds = fp.duration.as_secs_f64();
    if !(EXTRACT_LONG_MIN_SECONDS..=EXTRACT_LONG_MAX_SECONDS).contains(&seconds) {
        return Err(format!(
            "{label} measured {seconds:.1}s, expected about 180s"
        ));
    }
    let (min_hashes, max_hashes) = EXTRACT_LONG_RAW_HASHES;
    if !(min_hashes..=max_hashes).contains(&fp.raw.len()) {
        return Err(format!(
            "{label} produced {} raw sub-fingerprints, expected {min_hashes}..={max_hashes}",
            fp.raw.len()
        ));
    }
    if fp.compressed.len() >= fp.raw.len() * 4 {
        return Err(format!(
            "{label} compressed {} bytes from {} raw hashes, not compressed",
            fp.compressed.len(),
            fp.raw.len()
        ));
    }
    let decoded = fingerprinter
        .decompress_fingerprint(&fp.compressed)
        .map_err(|error| format!("{label} compressed round-trip failed: {error}"))?;
    if decoded != fp.raw {
        return Err(format!(
            "{label} compressed bytes did not round-trip to the raw sequence"
        ));
    }
    Ok(())
}

/// Build one ~3-minute WAV from the committed corpus recordings and
/// fingerprint it with the production adapter, so `fingerprint.storage`
/// measures real compressed bytes for a 3-minute Track rather than a 15-second
/// clip. The corpus audio is decoded through the production decoder,
/// concatenated into a temporary 16-bit PCM WAV (never committed), and
/// fingerprinted once.
fn compute_fixture_blob() -> Result<FixtureBlob, String> {
    let (sample_rate, channels, wav_frames) = assemble_corpus_wav(THREE_MINUTE_SECONDS)?;
    let dir = tempfile::tempdir()
        .map_err(|error| format!("cannot create a temp dir for the 3-minute WAV: {error}"))?;
    let wav_path = dir.path().join("three_minute.wav");
    write_pcm16_wav(&wav_path, sample_rate, channels, &wav_frames)?;
    let fingerprinter = ChromaprintFingerprinter::new();
    let outcome = fingerprinter
        .fingerprint_track(&wav_path)
        .map_err(|error| format!("cannot fingerprint the 3-minute WAV: {error}"))?;
    drop(dir);
    match outcome {
        FingerprintOutcome::Ready(fp) => {
            verify_three_minute_extraction(fingerprinter, &fp, "the 3-minute WAV")?;
            Ok((
                fp.compressed,
                Some(fp.duration.as_nanos().try_into().unwrap_or(i64::MAX)),
            ))
        }
        FingerprintOutcome::TooShort { .. } | FingerprintOutcome::Unreadable { .. } => {
            Err("the 3-minute WAV did not fingerprint as ready".to_string())
        }
    }
}

/// Ensure the cached `fingerprint.extract.long` fixture: the ~3-minute WAV
/// assembled from the committed corpus recordings, written as a canonical
/// RIFF/WAV file under its marker. Returns the WAV path.
fn ensure_extract_long_fixture(workspace: &Workspace) -> Result<PathBuf, String> {
    let marker = FixtureMarker::new(EXTRACT_LONG_KIND, 1)
        .variant(EXTRACT_LONG_VARIANT)
        .generator_version(1);
    let dir = marker.ensure_in(workspace, |tmp| {
        let (sample_rate, channels, wav_frames) = assemble_corpus_wav(THREE_MINUTE_SECONDS)?;
        write_pcm16_wav(
            &tmp.join("three_minute.wav"),
            sample_rate,
            channels,
            &wav_frames,
        )
    })?;
    let wav_path = dir.join("three_minute.wav");
    // The fixture WAV path is the Track id the production fingerprinter reads.
    let track_id = TrackId::from_path(&wav_path);
    if track_id.0 != wav_path.to_string_lossy() {
        return Err(format!(
            "fixture WAV path {} is not a valid Track id",
            wav_path.display()
        ));
    }
    Ok(wav_path)
}

/// One timed `fingerprint.extract.long` sample: `EXTRACT_LONG_ROUNDS`
/// sequential extractions of the same WAV, timed together, each verified.
fn extract_long_trial(
    fingerprinter: ChromaprintFingerprinter,
    wav_path: &Path,
) -> Result<(), String> {
    for round in 0..EXTRACT_LONG_ROUNDS {
        let outcome = fingerprinter
            .fingerprint_track(wav_path)
            .map_err(|error| format!("fingerprint failed for {}: {error}", wav_path.display()))?;
        let FingerprintOutcome::Ready(fp) = outcome else {
            return Err(format!(
                "{} round {round} did not fingerprint as ready",
                wav_path.display()
            ));
        };
        verify_three_minute_extraction(
            fingerprinter,
            &fp,
            &format!("{} round {round}", wav_path.display()),
        )?;
    }
    Ok(())
}

/// Shape of the cached 3-minute WAV as observed on a fresh verified pass:
/// measured duration, raw sub-fingerprints, and compressed bytes of one round.
struct ThreeMinuteShape {
    duration_secs: f64,
    raw_hashes: usize,
    compressed_bytes: usize,
}

fn three_minute_shape(
    fingerprinter: ChromaprintFingerprinter,
    wav_path: &Path,
) -> Result<ThreeMinuteShape, String> {
    let outcome = fingerprinter
        .fingerprint_track(wav_path)
        .map_err(|error| format!("cannot fingerprint {}: {error}", wav_path.display()))?;
    let FingerprintOutcome::Ready(fp) = outcome else {
        return Err(format!(
            "{} did not fingerprint as ready on the shape pass",
            wav_path.display()
        ));
    };
    verify_three_minute_extraction(fingerprinter, &fp, &wav_path.display().to_string())?;
    Ok(ThreeMinuteShape {
        duration_secs: fp.duration.as_secs_f64(),
        raw_hashes: fp.raw.len(),
        compressed_bytes: fp.compressed.len(),
    })
}

/// `fingerprint.extract.long`: three timed extractions of the cached
/// ~3-minute WAV per sample.
#[allow(clippy::cast_precision_loss)]
pub fn measure_extract_long(
    workspace: &Workspace,
    case: &Case,
    runs: usize,
) -> Result<Measurement, String> {
    let wav_path = ensure_extract_long_fixture(workspace)?;
    let fingerprinter = ChromaprintFingerprinter::new();
    // One untimed extraction warms the OS file cache; the notes say so.
    let warm = three_minute_shape(fingerprinter, &wav_path)?;
    let work = Some(u64::try_from(EXTRACT_LONG_ROUNDS).unwrap_or(u64::MAX));
    let mut measurement =
        measure_case(case, runs, work, Some("tracks"), EXTRACT_LONG_NOTES, || {
            extract_long_trial(fingerprinter, &wav_path)
        });
    // Record seconds/Track and real-time factor from the median sample; the
    // shape values are one round's raw-hash and compressed-byte counts.
    let total_audio_secs = warm.duration_secs * EXTRACT_LONG_ROUNDS as f64;
    let median_seconds = measurement.median_ns as f64 / 1e9;
    let seconds_per_track = median_seconds / EXTRACT_LONG_ROUNDS as f64;
    let rt_factor = if median_seconds > 0.0 {
        total_audio_secs / median_seconds
    } else {
        0.0
    };
    measurement.notes = format!(
        "{EXTRACT_LONG_NOTES}; tracks={EXTRACT_LONG_ROUNDS}; formats=wav; audio={total_audio_secs:.1}s; raw_hashes_per_round={}; compressed_bytes_per_round={}; median_seconds_per_track={seconds_per_track:.4}; realtime_factor={rt_factor:.1}x",
        warm.raw_hashes, warm.compressed_bytes
    );
    Ok(measurement)
}

/// The non-duplicate corpus recordings the bulk Tracks are spliced from. The
/// reference recording's encodes and master (`main.flac`, `main_mp3_320.mp3`,
/// `main_mp3_128.mp3`, `main_aac.m4a`, `main_master.flac`) are reserved for
/// the seeded duplicate groups.
const PASS_BULK_SOURCES: [&str; 4] = [
    "live.flac",
    "unrelated_a.flac",
    "unrelated_b.flac",
    "main.flac",
];
/// The reference recording's five encodes and master: the exact Gate 0
/// duplicate group every seeded group copies.
const PASS_GROUP_SOURCES: [&str; 5] = [
    "main.flac",
    "main_mp3_320.mp3",
    "main_mp3_128.mp3",
    "main_aac.m4a",
    "main_master.flac",
];
/// Every Nth Track starts a seeded duplicate group (the first Track of the
/// group; the remaining `PASS_GROUP_SOURCES.len() - 1` follow it).
const PASS_GROUP_STRIDE: usize = 100;
/// Chunks spliced into each bulk Track.
const PASS_BULK_CHUNKS: usize = 4;
/// Length of one spliced chunk in frames (about 1.25 s at 44.1 kHz).
const PASS_CHUNK_FRAMES: usize = 55_125;
/// First source chunk offset of a bulk Track's splice (frames into the
/// decoded recording); every Track starts at a different position so no two
/// bulk Tracks share an aligned window.
const PASS_OFFSET_START: usize = 1_234;
/// Step between consecutive Tracks' starting offsets (prime, frames).
const PASS_OFFSET_STEP: usize = 7_919;
/// Chunk boundaries are placed at distinct per-Track positions.
const PASS_CHUNK_STRIDE: usize = 37;
/// The marker kind of the cached `fingerprint.pass` fixture.
const PASS_FIXTURE_KIND: &str = "fingerprint-pass";
/// The marker variant: the bulk splice generator and the seeded group set.
const PASS_FIXTURE_VARIANT: &str = "splice4-nondup-plus-main-group";
/// Rows per `apply_scan_batch` call while seeding the fixture store.
const PASS_SEED_BATCH_SIZE: usize = 500;

/// One Track's role in the `fingerprint.pass` fixture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PassTrackRole {
    /// A bulk Track: a distinct spliced recording.
    Bulk,
    /// Member `member` of seeded duplicate group `group`.
    Seeded { group: usize, member: usize },
}

/// The `fingerprint.pass` fixture layout: `count` Tracks, `count /
/// PASS_GROUP_STRIDE` seeded groups (each `PASS_GROUP_SOURCES.len()` members,
/// starting at Track `group * PASS_GROUP_STRIDE`), the rest bulk Tracks.
///
/// Every seeded group copies the same reference recording family, so the
/// production matcher verifies every pair among all seeded Tracks: the exact
/// expected edge set is the complete clique over the `seeded_tracks` seeded
/// Tracks, and no bulk Track participates.
struct PassFixtureLayout {
    count: usize,
    groups: usize,
    seeded_tracks: usize,
    seeded_pairs: usize,
}

impl PassFixtureLayout {
    fn new(count: usize) -> Result<Self, String> {
        if count < PASS_GROUP_STRIDE {
            return Err(format!(
                "fingerprint.pass needs at least {PASS_GROUP_STRIDE} Tracks for one seeded group, got {count}"
            ));
        }
        let groups = count / PASS_GROUP_STRIDE;
        let seeded_tracks = groups * PASS_GROUP_SOURCES.len();
        Ok(Self {
            count,
            groups,
            seeded_tracks,
            seeded_pairs: seeded_tracks * seeded_tracks.saturating_sub(1) / 2,
        })
    }

    /// The role of Track `index`.
    fn role(index: usize) -> PassTrackRole {
        let stride = PASS_GROUP_STRIDE;
        if index % stride < PASS_GROUP_SOURCES.len() {
            PassTrackRole::Seeded {
                group: index / stride,
                member: index % stride,
            }
        } else {
            PassTrackRole::Bulk
        }
    }

    /// The exact seeded pair set, as the store's `duplicate_edges` holds it:
    /// every unordered pair of seeded Tracks as `(track_a, track_b)` path
    /// strings with `track_a < track_b`, keyed by the library root the
    /// fixture was built under. Seeded groups all copy the reference
    /// recording family, so the set is the complete clique over all seeded
    /// Tracks.
    fn seeded_pairs(&self, library_root: &Path) -> BTreeSet<(String, String)> {
        let mut members: Vec<String> = Vec::with_capacity(self.seeded_tracks);
        for index in 0..self.count {
            if matches!(Self::role(index), PassTrackRole::Seeded { .. }) {
                members.push(Self::audio_absolute_path(library_root, index));
            }
        }
        let mut pairs = BTreeSet::new();
        for (a_index, a) in members.iter().enumerate() {
            for b in &members[a_index + 1..] {
                pairs.insert(ordered_pair(a, b));
            }
        }
        pairs
    }

    /// The absolute path of Track `index`'s audio file under `library_root`.
    fn audio_absolute_path(library_root: &Path, index: usize) -> String {
        library_root
            .join(Self::audio_relative_path(index))
            .to_string_lossy()
            .into_owned()
    }

    /// The fixture's relative audio path for Track `index`, under the fixture
    /// directory (the store's Track paths are absolute paths into it).
    fn audio_relative_path(index: usize) -> PathBuf {
        match Self::role(index) {
            PassTrackRole::Seeded { group, member } => {
                let source = PASS_GROUP_SOURCES[member];
                Path::new("seeded")
                    .join(format!("group-{group:04}"))
                    .join(source)
            }
            PassTrackRole::Bulk => Path::new("bulk").join(format!("track-{index:06}.wav")),
        }
    }
}

/// A pair of path strings with its endpoints in the store's `track_a <
/// track_b` order.
fn ordered_pair(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_string(), b.to_string())
    } else {
        (b.to_string(), a.to_string())
    }
}

/// Interleaved frames of one decoded recording.
struct PcmRecording {
    sample_rate: u32,
    channels: u16,
    samples: Vec<i16>,
}

impl PcmRecording {
    fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels)
    }
}

/// The four decoded non-duplicate corpus recordings the bulk Tracks splice.
struct BulkSources {
    recordings: Vec<PcmRecording>,
}

impl BulkSources {
    fn load(corpus: &Path) -> Result<Self, String> {
        let mut recordings = Vec::with_capacity(PASS_BULK_SOURCES.len());
        let mut sample_rate = 0u32;
        let mut channels = 0u16;
        for name in PASS_BULK_SOURCES {
            let decoded = decode_corpus_recording(corpus, name)?;
            if sample_rate == 0 {
                sample_rate = decoded.sample_rate;
                channels = decoded.channels;
            } else if decoded.sample_rate != sample_rate || decoded.channels != channels {
                return Err(format!(
                    "bulk corpus file {name} has a different sample shape"
                ));
            }
            recordings.push(PcmRecording {
                sample_rate: decoded.sample_rate,
                channels: decoded.channels,
                samples: decoded.samples,
            });
        }
        Ok(Self { recordings })
    }

    /// Build bulk Track `index`'s interleaved PCM: `PASS_BULK_CHUNKS` chunks,
    /// each taken from a different source recording at a per-Track offset and
    /// length, so every bulk Track is a distinct recording.
    fn splice(&self, index: usize) -> Result<(u32, u16, Vec<i16>), String> {
        let channels = self.recordings[0].channels;
        let sample_rate = self.recordings[0].sample_rate;
        let channel_count = usize::from(channels);
        let mut frames: Vec<i16> =
            Vec::with_capacity(PASS_BULK_CHUNKS * PASS_CHUNK_FRAMES * channel_count);
        let base_offset = PASS_OFFSET_START + index * PASS_OFFSET_STEP;
        for chunk in 0..PASS_BULK_CHUNKS {
            let source_index = (index / PASS_BULK_CHUNKS + chunk) % self.recordings.len();
            let source = &self.recordings[source_index];
            let source_frames = source.frames();
            if source_frames == 0 {
                return Err("a bulk corpus recording decoded to no audio".to_string());
            }
            let chunk_len = PASS_CHUNK_FRAMES.min(source_frames);
            let offset =
                (base_offset + chunk * PASS_CHUNK_STRIDE) % (source_frames - chunk_len + 1);
            let start = offset * channel_count;
            let end = start + chunk_len * channel_count;
            frames.extend_from_slice(&source.samples[start..end]);
        }
        Ok((sample_rate, channels, frames))
    }
}

/// Build the cached `fingerprint.pass` fixture: `count` real short WAV Tracks
/// plus a Tracks-only `riff.sqlite3` whose rows point at them. Bulk Tracks
/// are distinct spliced recordings; every `PASS_GROUP_STRIDE`-th Track starts
/// a seeded duplicate group whose members are byte copies of the reference
/// recording's five Gate 0 encodes and master.
fn ensure_pass_fixture(workspace: &Workspace, count: usize) -> Result<PassFixture, String> {
    let layout = PassFixtureLayout::new(count)?;
    let marker = FixtureMarker::new(PASS_FIXTURE_KIND, count)
        .variant(PASS_FIXTURE_VARIANT)
        .generator_version(1);
    let dir = marker.ensure_in(workspace, |tmp| {
        build_pass_fixture(tmp, &workspace.fixtures.join(marker.name()), &layout)
    })?;
    Ok(PassFixture {
        db_path: dir.join("riff.sqlite3"),
        library_root: dir.join("library"),
        layout,
    })
}

/// Build the fixture into `tmp`, writing Track paths that point at
/// `final_dir/library` — the location the fixture is renamed to once the
/// build succeeds, so the stored rows reference real files after the rename.
fn build_pass_fixture(
    tmp: &Path,
    final_dir: &Path,
    layout: &PassFixtureLayout,
) -> Result<(), String> {
    let corpus = corpus_audio_dir()?;
    let sources = BulkSources::load(&corpus)?;
    let final_library_root = final_dir.join("library");
    let library_root = tmp.join("library");
    std::fs::create_dir_all(&library_root)
        .map_err(|error| format!("cannot create {}: {error}", library_root.display()))?;

    // Materialize every Track's audio file first: bulk Tracks are spliced
    // into WAVs, seeded group members are byte copies of the corpus files.
    let mut tracks: Vec<Track> = Vec::with_capacity(layout.count);
    for index in 0..layout.count {
        let relative = PassFixtureLayout::audio_relative_path(index);
        let path = library_root.join(&relative);
        let track_path = final_library_root.join(&relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        }
        let role = PassFixtureLayout::role(index);
        let duration = match role {
            PassTrackRole::Seeded { member, .. } => {
                let source = PASS_GROUP_SOURCES[member];
                std::fs::copy(corpus.join(source), &path)
                    .map_err(|error| format!("cannot copy corpus file {source}: {error}"))?;
                Duration::from_secs(15)
            }
            PassTrackRole::Bulk => {
                let (sample_rate, channels, frames) = sources.splice(index)?;
                write_pcm16_wav(&path, sample_rate, channels, &frames)?;
                let frames = frames.len() / usize::from(channels);
                Duration::from_nanos(frames as u64 * 1_000_000_000 / u64::from(sample_rate))
            }
        };
        let metadata = TrackMetadata {
            title: Some(format!("Pass Track {index:06}")),
            artist: Some(format!("Artist {:04}", index / 100)),
            album: Some(format!("Album {:02}", (index / 20) % 10)),
            album_artist: Some(format!("Artist {:04}", index / 100)),
            track_number: Some(u32::try_from(index % 20 + 1).unwrap_or(1)),
            disc_number: Some(1),
            ..TrackMetadata::default()
        };
        let track = Track::fresh_scan(
            TrackId::from_path(&track_path),
            track_path,
            metadata,
            Some(duration),
            Some(44_100),
            Some(2),
            Some(UNIX_EPOCH + Duration::from_secs(index as u64)),
        );
        tracks.push(track);
    }

    // Seed the store with Tracks only: no fingerprint rows, no edges.
    let db_path = tmp.join("riff.sqlite3");
    let mut store = open_store(&db_path)?;
    for chunk_start in (0..layout.count).step_by(PASS_SEED_BATCH_SIZE) {
        let chunk_end = (chunk_start + PASS_SEED_BATCH_SIZE).min(layout.count);
        let batch: Vec<Track> = tracks[chunk_start..chunk_end].to_vec();
        store
            .apply_scan_batch(&batch)
            .map_err(|error| format!("cannot seed fingerprint.pass Tracks: {error}"))?;
    }
    let stored = store
        .all_track_ids()
        .map_err(|error| format!("cannot count the seeded fingerprint.pass Tracks: {error}"))?;
    if stored.len() != layout.count {
        return Err(format!(
            "fingerprint.pass fixture holds {} Tracks, expected {}",
            stored.len(),
            layout.count
        ));
    }
    let fingerprint_rows = store
        .all_fingerprint_metadata()
        .map_err(|error| format!("cannot read the fingerprint.pass fixture rows: {error}"))?;
    if !fingerprint_rows.is_empty() {
        return Err(format!(
            "fingerprint.pass fixture must carry Tracks only, found {} fingerprint rows",
            fingerprint_rows.len()
        ));
    }
    checkpoint(&store)?;
    drop(store);
    Ok(())
}

/// The cached `fingerprint.pass` fixture: its store snapshot, layout, and the
/// library root its Track paths point into.
struct PassFixture {
    db_path: PathBuf,
    library_root: PathBuf,
    layout: PassFixtureLayout,
}

/// Run one `fingerprint.pass` sample: copy the fixture store into a scratch
/// dir, open it, and run the production pass synchronously, timing selection,
/// extraction, durable commits, and matching together. Returns the report, the
/// stored-row and edge verification, and the post-pass checkpointed store size.
struct PassSample {
    elapsed_ns: u64,
    /// Rows committed to the store, of every status.
    fingerprinted: usize,
    /// Committed rows whose status is `ready`.
    ready: usize,
    /// Committed rows whose status is `too_short`.
    too_short: usize,
    /// Committed rows whose status is `unreadable`.
    unreadable: usize,
    /// Tracks whose current row needed no work.
    skipped: usize,
    /// Ready rows that matching completed (`matched = 1`).
    matched: usize,
    /// Verified duplicate edges committed in this pass.
    edges_committed: usize,
    /// Tracks whose decode, stamp read, or batch commit failed.
    failed: usize,
    /// The database size after the pass and a WAL checkpoint.
    db_bytes: u64,
    /// Growth over the copied fixture store size.
    db_growth: u64,
    /// Total audio seconds of the fixture Tracks (from the stored rows).
    audio_seconds: f64,
}

#[allow(clippy::cast_precision_loss)]
#[allow(clippy::too_many_lines)]
fn pass_trial(workspace: &Workspace, fixture: &PassFixture) -> Result<PassSample, String> {
    let layout = &fixture.layout;
    let dir = workspace.scratch_dir("perf-fingerprint-pass-")?;
    let db_path = dir.path().join("riff.sqlite3");
    std::fs::copy(&fixture.db_path, &db_path)
        .map_err(|error| format!("cannot copy the fingerprint.pass fixture store: {error}"))?;
    let before_bytes = database_bytes(&db_path);
    let store = open_store(&db_path)?;

    let fingerprint_queries = CountingFingerprintQueryStore::new(store.clone());
    let fingerprint_mutations = CountingFingerprintMutationStore::new(store.clone());
    let mutation_counters = fingerprint_mutations.counters().clone();
    let mut pass = FingerprintPass::new(
        Box::new(ChromaprintFingerprinter::new()),
        Box::new(store.clone()),
        Box::new(fingerprint_queries),
        Box::new(fingerprint_mutations),
        CURRENT_ALGORITHM_VERSION,
        Box::new(file_source_stamp),
        Arc::new(AlwaysAvailable),
    );
    let cancel = CancelToken::new();
    let budget = WorkBudget::default();
    let started = Instant::now();
    let report = pass.run(&cancel, &budget, |_, _| {});
    let elapsed_ns = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);

    // Verify the stored rows and edges through the same underlying store the
    // pass wrote, then checkpoint and measure the on-disk size.
    let metadata = store
        .all_fingerprint_metadata()
        .map_err(|error| format!("cannot read stored fingerprint metadata: {error}"))?;
    let edges = store
        .duplicate_edges()
        .map_err(|error| format!("cannot read stored duplicate edges: {error}"))?;
    let mut stored_pairs = BTreeSet::new();
    for edge in &edges {
        stored_pairs.insert(ordered_pair(&edge.track_a.0, &edge.track_b.0));
    }
    let expected_pairs = layout.seeded_pairs(&fixture.library_root);
    // No bulk Track may participate in any stored edge: every endpoint of
    // every stored edge must be a seeded Track.
    let seeded_paths: BTreeSet<&str> = expected_pairs
        .iter()
        .flat_map(|(a, b)| [a.as_str(), b.as_str()])
        .collect();
    for (a, b) in &stored_pairs {
        for path in [a.as_str(), b.as_str()] {
            if !seeded_paths.contains(path) {
                return Err(format!(
                    "duplicate_edges holds an edge involving non-seeded Track {path}"
                ));
            }
        }
    }
    let unexpected: Vec<&(String, String)> = stored_pairs
        .iter()
        .filter(|pair| !expected_pairs.contains(*pair))
        .collect();
    if !unexpected.is_empty() {
        let sample: Vec<String> = unexpected
            .iter()
            .take(5)
            .map(|pair| format!("{}/{}", pair.0, pair.1))
            .collect();
        return Err(format!(
            "duplicate_edges holds {} unexpected pairs (not seeded duplicate pairs), e.g. {sample:?}",
            unexpected.len()
        ));
    }
    if stored_pairs.len() != edges.len() {
        return Err(format!(
            "duplicate_edges holds {} edges but only {} distinct pairs",
            edges.len(),
            stored_pairs.len()
        ));
    }
    for pair in &expected_pairs {
        if !stored_pairs.contains(pair) {
            return Err(format!(
                "seeded duplicate pair {}/{} was not committed",
                pair.0, pair.1
            ));
        }
    }
    // Verify the report against the fixture.
    verify_pass_report(&report, layout)?;
    let ready_rows = metadata
        .iter()
        .filter(|row| row.status == FingerprintStatus::Ready)
        .count();
    if ready_rows != metadata.len() {
        return Err(format!(
            "stored fingerprint rows hold {} non-ready rows, expected all ready",
            metadata.len() - ready_rows
        ));
    }
    if metadata.len() != layout.count {
        return Err(format!(
            "stored fingerprint rows hold {} rows, expected {}",
            metadata.len(),
            layout.count
        ));
    }
    let mut audio_nanos: i64 = 0;
    for row in &metadata {
        if row.algorithm_version != CURRENT_ALGORITHM_VERSION {
            return Err(format!(
                "stored row {} carries algorithm version {}, expected {CURRENT_ALGORITHM_VERSION}",
                row.path.0, row.algorithm_version
            ));
        }
        if !row.matched {
            return Err(format!("stored row {} is not marked matched", row.path.0));
        }
        let duration = row
            .duration_nanos
            .ok_or_else(|| format!("stored row {} has no duration", row.path.0))?;
        if duration <= 0 {
            return Err(format!(
                "stored row {} has a non-positive duration {duration}",
                row.path.0
            ));
        }
        audio_nanos = audio_nanos.saturating_add(duration);
    }
    let audio_seconds = audio_nanos as f64 / 1e9;
    let fingerprint_batches = mutation_counters.apply_fingerprint_batch.get();
    let match_batches = mutation_counters.apply_match_batch.get();
    if fingerprint_batches == 0 || match_batches == 0 {
        return Err(format!(
            "the pass issued {fingerprint_batches} fingerprint batches and {match_batches} match batches, expected both"
        ));
    }

    drop(pass);
    checkpoint(&store)?;
    let db_bytes = database_bytes(&db_path);
    drop(store);
    let db_growth = db_bytes.saturating_sub(before_bytes);
    if db_growth == 0 {
        return Err(format!(
            "the pass did not grow the copied store ({before_bytes} bytes before, {db_bytes} after)"
        ));
    }
    Ok(PassSample {
        elapsed_ns,
        fingerprinted: report.fingerprinted,
        ready: report.ready,
        too_short: report.too_short,
        unreadable: report.unreadable,
        skipped: report.skipped,
        matched: report.matched,
        edges_committed: report.edges_committed,
        failed: report.failed,
        db_bytes,
        db_growth,
        audio_seconds,
    })
}

/// `fingerprint.pass`: one timed production `FingerprintPass::run` per sample
/// over a copy of the cached Tracks-only fixture store.
#[allow(clippy::cast_precision_loss)]
pub fn measure_pass(
    workspace: &Workspace,
    case: &Case,
    tracks: usize,
    runs: usize,
) -> Result<Measurement, String> {
    let fixture = ensure_pass_fixture(workspace, tracks)?;
    // One untimed warmup pass warms the OS file cache, the store page cache,
    // and the fingerprinter; the notes say so.
    pass_trial(workspace, &fixture)?;
    let mut samples = Vec::with_capacity(runs);
    let mut errors = 0usize;
    let mut last: Option<PassSample> = None;
    for _ in 0..runs {
        match pass_trial(workspace, &fixture) {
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
    let work = Some(u64::try_from(tracks).unwrap_or(u64::MAX));
    let mut measurement = Measurement::from_samples(
        case,
        samples,
        errors,
        runs,
        work,
        Some("tracks"),
        PASS_NOTES,
    );
    if let Some(sample) = last {
        let growth_per_track = if tracks > 0 {
            sample.db_growth / tracks as u64
        } else {
            0
        };
        let median_seconds = measurement.median_ns as f64 / 1e9;
        let seconds_per_track = if tracks > 0 {
            median_seconds / tracks as f64
        } else {
            0.0
        };
        let rt_factor = if median_seconds > 0.0 {
            sample.audio_seconds / median_seconds
        } else {
            0.0
        };
        measurement = measurement.with_result_bytes(sample.db_bytes);
        measurement.notes = format!(
            "{PASS_NOTES}; tracks={tracks}; seeded_groups={}; fingerprinted={}; ready={}; too_short={}; unreadable={}; skipped={}; matched={}; edges_committed={}; failed={}; db_growth_bytes={}; db_growth_bytes_per_track={growth_per_track}; median_seconds_per_track={seconds_per_track:.4}; realtime_factor={rt_factor:.1}x; {}",
            fixture.layout.groups,
            sample.fingerprinted,
            sample.ready,
            sample.too_short,
            sample.unreadable,
            sample.skipped,
            sample.matched,
            sample.edges_committed,
            sample.failed,
            sample.db_growth,
            crate::notes::peak_rss()
        );
    }
    Ok(measurement)
}

/// Verify the pass report against the fixture's expected counts.
fn verify_pass_report(
    report: &riff_library::app::fingerprint_pass::FingerprintPassReport,
    layout: &PassFixtureLayout,
) -> Result<(), String> {
    if report.failed != 0 {
        return Err(format!(
            "the pass reported {} failures: {:?}",
            report.failed, report.first_failure
        ));
    }
    if report.cancelled {
        return Err("the pass reported cancellation".to_string());
    }
    if report.fingerprinted != layout.count {
        return Err(format!(
            "the pass fingerprinted {} of {} Tracks",
            report.fingerprinted, layout.count
        ));
    }
    if report.skipped != 0 {
        return Err(format!("the pass skipped {} Tracks", report.skipped));
    }
    if report.ready + report.too_short + report.unreadable != layout.count {
        return Err(format!(
            "the pass status counts {} + {} + {} do not sum to {}",
            report.ready, report.too_short, report.unreadable, layout.count
        ));
    }
    if report.too_short != 0 || report.unreadable != 0 {
        return Err(format!(
            "the pass reported {} too_short and {} unreadable Tracks, expected all ready",
            report.too_short, report.unreadable
        ));
    }
    if report.match_pending != 0 {
        return Err(format!(
            "the pass left {} Tracks pending matching",
            report.match_pending
        ));
    }
    if report.matched != report.ready {
        return Err(format!(
            "the pass matched {} of {} ready Tracks",
            report.matched, report.ready
        ));
    }
    if report.edges_committed != layout.seeded_pairs {
        return Err(format!(
            "the pass committed {} edges, expected exactly the {} seeded pairs",
            report.edges_committed, layout.seeded_pairs
        ));
    }
    Ok(())
}

/// Write interleaved 16-bit PCM samples as a canonical RIFF/WAVE file.
fn write_pcm16_wav(
    path: &Path,
    sample_rate: u32,
    channels: u16,
    samples: &[i16],
) -> Result<(), String> {
    use std::io::Write;
    let data_bytes = u32::try_from(samples.len() * 2)
        .map_err(|_| "the 3-minute WAV exceeds the RIFF size limit".to_string())?;
    let mut file = std::fs::File::create(path)
        .map_err(|error| format!("cannot create {}: {error}", path.display()))?;
    let write_all = |file: &mut std::fs::File, bytes: &[u8]| -> Result<(), String> {
        file.write_all(bytes)
            .map_err(|error| format!("cannot write the WAV: {error}"))
    };
    write_all(&mut file, b"RIFF")?;
    write_all(&mut file, &(36u32 + data_bytes).to_le_bytes())?;
    write_all(&mut file, b"WAVE")?;
    write_all(&mut file, b"fmt ")?;
    write_all(&mut file, &16u32.to_le_bytes())?;
    write_all(&mut file, &1u16.to_le_bytes())?;
    write_all(&mut file, &channels.to_le_bytes())?;
    write_all(&mut file, &sample_rate.to_le_bytes())?;
    let byte_rate = sample_rate * u32::from(channels) * 2;
    write_all(&mut file, &byte_rate.to_le_bytes())?;
    let block_align = channels * 2;
    write_all(&mut file, &block_align.to_le_bytes())?;
    write_all(&mut file, &16u16.to_le_bytes())?;
    write_all(&mut file, b"data")?;
    write_all(&mut file, &data_bytes.to_le_bytes())?;
    let mut buffer: Vec<u8> = Vec::with_capacity(samples.len() * 2);
    for &sample in samples {
        buffer.extend_from_slice(&sample.to_le_bytes());
    }
    write_all(&mut file, &buffer)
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
    blob: &FixtureBlob,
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
                let (blob, duration_nanos) = blob;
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
    let expected_blob_bytes: u64 = (blob.0.len() as u64).saturating_mul(count as u64);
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
    let blob = compute_fixture_blob()?;
    let mut samples = Vec::with_capacity(runs);
    let mut errors = 0usize;
    let mut last: Option<StorageSample> = None;
    for _ in 0..runs {
        match storage_trial(workspace, count, &blob) {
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
            "{STORAGE_NOTES}; tracks={count}; compressed_bytes_per_track={compressed_per_track}; db_growth_bytes={}; db_growth_bytes_per_track={growth_per_track}; total_db_bytes={}; fixture_blob_bytes={}; fixture_blob_seconds=180",
            sample.growth,
            sample.bytes,
            blob.0.len()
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
            FingerprintKind::ExtractLong => measure_extract_long(workspace, case, runs)?,
            FingerprintKind::Pass { tracks } => measure_pass(workspace, case, tracks, runs)?,
            FingerprintKind::Storage { tracks } => measure_storage(workspace, case, tracks, runs)?,
        };
        measurements.push(measurement);
    }
    Ok(measurements)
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

    #[test]
    fn pass_layout_seeds_every_100th_track_and_counts_the_seeded_clique() {
        let smoke = PassFixtureLayout::new(100).expect("smoke layout");
        assert_eq!(smoke.groups, 1);
        assert_eq!(smoke.seeded_tracks, 5);
        assert_eq!(smoke.seeded_pairs, 10);
        assert_eq!(
            PassFixtureLayout::role(0),
            PassTrackRole::Seeded {
                group: 0,
                member: 0
            }
        );
        assert_eq!(
            PassFixtureLayout::role(4),
            PassTrackRole::Seeded {
                group: 0,
                member: 4
            }
        );
        assert_eq!(PassFixtureLayout::role(5), PassTrackRole::Bulk);
        assert_eq!(PassFixtureLayout::role(99), PassTrackRole::Bulk);

        let core = PassFixtureLayout::new(500).expect("core layout");
        assert_eq!(core.groups, 5);
        assert_eq!(core.seeded_tracks, 25);
        assert_eq!(core.seeded_pairs, 300);
        assert_eq!(
            PassFixtureLayout::role(100),
            PassTrackRole::Seeded {
                group: 1,
                member: 0
            }
        );
        assert_eq!(
            PassFixtureLayout::role(104),
            PassTrackRole::Seeded {
                group: 1,
                member: 4
            }
        );
        assert_eq!(PassFixtureLayout::role(105), PassTrackRole::Bulk);
        assert_eq!(PassFixtureLayout::role(499), PassTrackRole::Bulk);

        // The seeded pair set is the complete clique over all seeded Tracks.
        let root = Path::new("fixture-root");
        let pairs = core.seeded_pairs(root);
        assert_eq!(pairs.len(), core.seeded_pairs);
        let members: BTreeSet<String> = (0..core.count)
            .filter(|&index| matches!(PassFixtureLayout::role(index), PassTrackRole::Seeded { .. }))
            .map(|index| PassFixtureLayout::audio_absolute_path(root, index))
            .collect();
        assert_eq!(members.len(), core.seeded_tracks);
        for (a, b) in &pairs {
            assert!(a < b, "track_a must sort before track_b");
            assert!(members.contains(a) && members.contains(b));
        }
        assert!(
            pairs
                .iter()
                .all(|(a, b)| !a.contains("bulk") && !b.contains("bulk")),
            "no bulk Track may be part of a seeded pair"
        );
        assert!(PassFixtureLayout::new(99).is_err());
    }
}
