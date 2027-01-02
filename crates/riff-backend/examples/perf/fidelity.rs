//! The fidelity suite: production Fidelity analysis, library-wide passes,
//! Passport reads, flagged review paging, inspection, and storage growth over
//! cached fixtures with exact per-trial verification.

use crate::counters::CountingFidelityStore;
use crate::fixture::{FixtureMarker, Workspace, database_bytes, open_store, synthetic_track};
use crate::model::{Case, CaseKind, FidelityKind, Measurement, Profile, measure_case};
use crate::notes::peak_rss;
use riff_backend::app::fidelity::{FIDELITY_ANALYSIS_VERSION, FindingInput, finding_mask};
use riff_backend::app::fidelity_pass::{FidelityCommand, FidelityPass, FidelityReport};
use riff_backend::app::store::{
    FidelityCoverage, FidelityStore, LibraryMutationStore, LibraryQueryStore, ListingWindow,
    PlaylistStore,
};
use riff_backend::app::traits::FidelityInspector;
use riff_backend::app::views::{SessionViews, TrackFidelityRead};
use riff_infra::audio::{
    SymphoniaDecoder, SymphoniaFidelityAnalyzer, SymphoniaFidelityInspector,
    fidelity_inspector::{LOUDNESS_HISTOGRAM_BINS, MAX_SPECTROGRAM_HEIGHT, MAX_SPECTROGRAM_WIDTH},
};
use riff_infra::filesystem::FileSourceStamps;
use riff_infra::store::SqliteStore;
use riff_library::app::fidelity::{Finding, findings};
use riff_library::infra::ports::FidelityAnalyzer;
use riff_library::test_support::AlwaysAvailable;
use riff_load_balancer::app::cancel_token::CancelToken;
use riff_load_balancer::app::work_budget::WorkBudget;
use riff_persistence::fidelity::{
    AudioCodec, FidelityFacts, FidelityStatus, IntegrityOutcome, TrackFidelity,
};
use riff_persistence::fingerprint::FingerprintQueryStore;
use riff_persistence::track::{Track, TrackId, TrackMetadata};
use serde::Deserialize;
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

const ANALYZE_SOURCES: [(&str, &str); 3] = [
    ("fullband_44k16.flac", "genuine_fullband_stereo_44k16"),
    ("hires_96k24.flac", "genuine_hires_96k24"),
    ("alac.m4a", "alac"),
];
const LONG_SECONDS: usize = 180;
const LONG_SAMPLE_RATE: u32 = 44_100;
const LONG_CHANNELS: u16 = 2;
const INSPECT_ROUNDS: usize = 3;
const STORAGE_BATCH_SIZE: usize = 1_000;
const VIEWS_WARM_CALLS: usize = 1_000;
const FLAGGED_WINDOW_SIZE: usize = 50;
const PASS_STORAGE_BATCH: usize = 1_000;

const ANALYZE_NOTES: &str = "copies of three committed Gate 0 fidelity corpus fixtures (44.1/16 full-band FLAC, 96/24 hi-res FLAC, and ALAC); one untimed pass warmed the OS file cache before the timed samples; every analysis is verified against the manifest status, codec, rate, channels, bit depth, duration, facts, and absence of error";
const ANALYZE_LONG_NOTES: &str = "one deterministic non-silent 180-second 44.1 kHz 16-bit stereo PCM WAV assembled from committed fidelity corpus recordings through the production decoder; one untimed analysis warmed the OS file cache; every analysis is verified for PCM/44.1k/stereo/16-bit, decoded duration, plausible loudness and bandwidth, facts, and absence of error";
const PASS_NOTES: &str = "cached real-audio fixture with Tracks only; each sample copies the store and runs the production library-wide Fidelity Pass (force=true) through SymphoniaFidelityAnalyzer, FileSourceStamps, SqliteStore, AlwaysAvailable, and WorkBudget; report counts, stored rows, coverage, failed-row shape, and successful-row shape are verified; one untimed warmup ran before samples";
const FIRST_READ_NOTES: &str = "cached Passport fixture with exact ready/silent/failed/flagged/unanalyzed populations; each sample opens a fresh store connection, constructs SessionViews, and times the first known track_fidelity + fidelity_coverage pair; warm_read_ns_per_call is the median of 1000 cached track_fidelity + fidelity_coverage pairs on the same views";
const FLAGGED_NOTES: &str = "cached Passport fixture with exact flagged rows; each sample constructs fresh SessionViews and walks every production flagged_window from index 0 to the end, verifying exact order, status, error, finding mask, Passport facts, coverage, and no skipped or duplicated rows; warm_read_ns_per_call is the median of a complete flagged_window walk over all rows on the same warmed views, reported per flagged row";
const INSPECT_NOTES: &str = "the generated 180-second PCM WAV is inspected through SymphoniaFidelityInspector::inspect_track; one untimed inspection warmed the OS file cache; each sample runs three inspections and verifies the bounded 1024x256 spectrogram grid, Nyquist frequency, 120-bin loudness histogram bounds, and decoded duration";
const STORAGE_NOTES: &str = "each sample builds a fresh SqliteStore with query-fixture Track rows, checkpoints the Tracks-only baseline, inserts one realistic Ready Passport per Track through upsert_fidelity_batch in 1000-row batches, checkpoints with PRAGMA wal_checkpoint(TRUNCATE), verifies every row round-trips, and reports checkpointed on-disk size";

#[derive(Debug, Clone)]
struct ManifestFile {
    id: String,
    path: String,
    codec: Option<String>,
    sample_rate_hz: Option<u32>,
    channels: Option<u16>,
    bit_depth: Option<u16>,
    duration_seconds: Option<f64>,
    expected: ManifestExpected,
}

#[derive(Debug, Clone)]
struct ManifestExpected {
    analysis: String,
    codec: Option<String>,
    error: bool,
    required_findings: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawManifest {
    files: Vec<RawManifestFile>,
}

#[derive(Debug, Deserialize)]
struct RawManifestFile {
    id: String,
    path: String,
    codec: Option<String>,
    sample_rate_hz: Option<u32>,
    channels: Option<u16>,
    bit_depth: Option<u16>,
    duration_seconds: Option<f64>,
    expected: RawManifestExpected,
}

#[derive(Debug, Deserialize)]
struct RawManifestExpected {
    analysis: String,
    codec: Option<String>,
    error: bool,
    #[serde(default)]
    required_findings: Vec<String>,
}

impl ManifestFile {
    fn expected_status(&self) -> Result<FidelityStatus, String> {
        match self.expected.analysis.as_str() {
            "ready" | "probe_alac" => Ok(FidelityStatus::Ready),
            "silent" => Ok(FidelityStatus::Silent),
            "error" => Ok(FidelityStatus::Failed),
            other => Err(format!("unsupported manifest analysis outcome {other:?}")),
        }
    }

    fn expected_codec(&self) -> Result<AudioCodec, String> {
        let name = self
            .expected
            .codec
            .as_deref()
            .or(self.codec.as_deref())
            .ok_or_else(|| format!("manifest fixture {} has no expected codec", self.id))?;
        Ok(AudioCodec::from_stored(name, true))
    }
}

fn fidelity_corpus_dir() -> Result<PathBuf, String> {
    let root = crate::fixture::workspace_root()?;
    let dir = root
        .join("crates")
        .join("riff-infra")
        .join("tests")
        .join("fixtures")
        .join("fidelity");
    if !dir.is_dir() {
        return Err(format!("fidelity corpus is missing at {}", dir.display()));
    }
    Ok(dir)
}

fn load_manifest(corpus: &Path) -> Result<Vec<ManifestFile>, String> {
    let bytes = std::fs::read(corpus.join("manifest.json"))
        .map_err(|error| format!("cannot read fidelity manifest: {error}"))?;
    let raw: RawManifest = serde_json::from_slice(&bytes)
        .map_err(|error| format!("cannot parse fidelity manifest: {error}"))?;
    Ok(raw
        .files
        .into_iter()
        .map(|file| ManifestFile {
            id: file.id,
            path: file.path,
            codec: file.codec,
            sample_rate_hz: file.sample_rate_hz,
            channels: file.channels,
            bit_depth: file.bit_depth,
            duration_seconds: file.duration_seconds,
            expected: ManifestExpected {
                analysis: file.expected.analysis,
                codec: file.expected.codec,
                error: file.expected.error,
                required_findings: file.expected.required_findings,
            },
        })
        .collect())
}

fn manifest_by_id<'a>(manifest: &'a [ManifestFile], id: &str) -> Result<&'a ManifestFile, String> {
    manifest
        .iter()
        .find(|file| file.id == id)
        .ok_or_else(|| format!("manifest fixture {id:?} is missing"))
}

fn ensure_analyze_fixture(workspace: &Workspace, rounds: usize) -> Result<PathBuf, String> {
    let corpus = fidelity_corpus_dir()?;
    let manifest = load_manifest(&corpus)?;
    let marker = FixtureMarker::new("fidelity-analyze", ANALYZE_SOURCES.len())
        .variant(&format!("r{rounds}"));
    let dir = marker.ensure_in(workspace, |tmp| {
        let library = tmp.join("library");
        std::fs::create_dir_all(&library)
            .map_err(|error| format!("cannot create {}: {error}", library.display()))?;
        for (name, id) in ANALYZE_SOURCES {
            let file = manifest_by_id(&manifest, id)?;
            std::fs::copy(corpus.join(&file.path), library.join(name))
                .map_err(|error| format!("cannot copy {}: {error}", file.path))?;
        }
        Ok(())
    })?;
    Ok(dir.join("library"))
}

fn ensure_long_fixture(workspace: &Workspace) -> Result<PathBuf, String> {
    let corpus = fidelity_corpus_dir()?;
    let manifest = load_manifest(&corpus)?;
    let marker = FixtureMarker::new("fidelity-long", LONG_SECONDS).variant("180s-pcm16");
    let dir = marker.ensure_in(workspace, |tmp| {
        let sources = [
            "genuine_fullband_stereo_44k16",
            "genuine_rolloff_14k",
            "genuine_brickwall_18k",
            "genuine_brickwall_20k",
        ];
        let mut interleaved: Vec<i16> = Vec::new();
        let mut sample_rate = 0_u32;
        let mut channels = 0_u16;
        for id in sources {
            let file = manifest_by_id(&manifest, id)?;
            let path = corpus.join(&file.path);
            let mut decoder = SymphoniaDecoder::new();
            let format = decoder
                .open(&path)
                .map_err(|error| format!("cannot open corpus recording {id}: {error}"))?;
            if sample_rate == 0 {
                sample_rate = format.sample_rate;
                channels = format.channels.max(1);
            } else if format.sample_rate != sample_rate || format.channels.max(1) != channels {
                return Err(format!(
                    "corpus recording {id} has a different sample shape ({}/{} vs {}/{})",
                    format.sample_rate, format.channels, sample_rate, channels
                ));
            }
            let mut chunk = vec![0.0_f32; 8192 * usize::from(channels)];
            loop {
                let written = decoder
                    .next_frames(&mut chunk)
                    .map_err(|error| format!("cannot decode corpus recording {id}: {error}"))?;
                if written == 0 {
                    break;
                }
                for &sample in &chunk[..written] {
                    #[allow(clippy::cast_possible_truncation)]
                    let pcm = (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
                    interleaved.push(pcm);
                }
            }
        }
        if sample_rate != LONG_SAMPLE_RATE || channels != LONG_CHANNELS {
            return Err(format!(
                "long fixture sources decoded as {sample_rate} Hz/{channels} channels, expected {LONG_SAMPLE_RATE}/{LONG_CHANNELS}"
            ));
        }
        if interleaved.is_empty() {
            return Err("long fixture sources decoded to no audio".to_string());
        }
        let target_frames = LONG_SAMPLE_RATE as usize * LONG_SECONDS;
        let mut frames = Vec::with_capacity(target_frames * usize::from(channels));
        while frames.len() / usize::from(channels) < target_frames {
            frames.extend_from_slice(&interleaved);
        }
        frames.truncate(target_frames * usize::from(channels));
        write_pcm16_wav(&tmp.join("long_180s.wav"), sample_rate, channels, &frames)
    })?;
    Ok(dir.join("long_180s.wav"))
}

fn write_pcm16_wav(
    path: &Path,
    sample_rate: u32,
    channels: u16,
    samples: &[i16],
) -> Result<(), String> {
    let data_bytes = u32::try_from(samples.len() * 2)
        .map_err(|_| "the long WAV exceeds the RIFF size limit".to_string())?;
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
    write_all(
        &mut file,
        &(sample_rate * u32::from(channels) * 2).to_le_bytes(),
    )?;
    write_all(&mut file, &(channels * 2).to_le_bytes())?;
    write_all(&mut file, &16u16.to_le_bytes())?;
    write_all(&mut file, b"data")?;
    write_all(&mut file, &data_bytes.to_le_bytes())?;
    for &sample in samples {
        write_all(&mut file, &sample.to_le_bytes())?;
    }
    Ok(())
}

#[allow(clippy::cast_precision_loss)]
fn verify_analysis(
    file: &ManifestFile,
    analysis: &riff_library::app::traits::TrackAnalysis,
) -> Result<(), String> {
    let expected_status = file.expected_status()?;
    if analysis.status != expected_status {
        return Err(format!(
            "{}: status {:?}, expected {:?}",
            file.id, analysis.status, expected_status
        ));
    }
    let expected_codec = file.expected_codec()?;
    if analysis.facts.codec != expected_codec {
        return Err(format!(
            "{}: codec {:?}, expected {:?}",
            file.id, analysis.facts.codec, expected_codec
        ));
    }
    if file.sample_rate_hz != Some(analysis.facts.sample_rate) {
        return Err(format!(
            "{}: sample rate {}, expected {:?}",
            file.id, analysis.facts.sample_rate, file.sample_rate_hz
        ));
    }
    if file.channels != Some(analysis.facts.channels) {
        return Err(format!(
            "{}: channels {}, expected {:?}",
            file.id, analysis.facts.channels, file.channels
        ));
    }
    let expected_bit_depth = if file.id == "alac" {
        None
    } else {
        file.bit_depth
    };
    if expected_bit_depth != analysis.facts.bit_depth {
        return Err(format!(
            "{}: bit depth {:?}, expected {:?}",
            file.id, analysis.facts.bit_depth, expected_bit_depth
        ));
    }
    let duration = analysis.facts.decoded_frames as f64 / f64::from(analysis.facts.sample_rate);
    if let Some(expected) = file.duration_seconds
        && (duration - expected).abs() > 0.1
    {
        return Err(format!(
            "{}: decoded duration {duration:.3}s, expected {expected:.3}s",
            file.id
        ));
    }
    let input = FindingInput {
        status: analysis.status,
        facts: Some(&analysis.facts),
        error: None,
    };
    for required in &file.expected.required_findings {
        if !findings(&input)
            .iter()
            .any(|finding| finding_kind(finding) == required)
        {
            return Err(format!(
                "{}: required finding {required} did not fire",
                file.id
            ));
        }
    }
    if finding_mask(&input) != 0 && analysis.status == FidelityStatus::Silent {
        return Err(format!(
            "{}: silent row unexpectedly has a finding mask",
            file.id
        ));
    }
    if file.expected.error {
        return Err(format!("{}: manifest expects an analysis error", file.id));
    }
    Ok(())
}

#[allow(clippy::cast_precision_loss)]
fn measure_analyze(
    workspace: &Workspace,
    case: &Case,
    rounds: usize,
    runs: usize,
) -> Result<Measurement, String> {
    let root = ensure_analyze_fixture(workspace, rounds)?;
    let corpus = fidelity_corpus_dir()?;
    let manifest = load_manifest(&corpus)?;
    let sources: Vec<(ManifestFile, PathBuf)> = ANALYZE_SOURCES
        .iter()
        .map(|(name, id)| Ok((manifest_by_id(&manifest, id)?.clone(), root.join(name))))
        .collect::<Result<_, String>>()?;
    let analyzer = SymphoniaFidelityAnalyzer::new();
    for (file, path) in &sources {
        let analysis = analyzer
            .analyze_track(path)
            .map_err(|error| format!("{}: warmup analysis failed: {error}", file.id))?;
        verify_analysis(file, &analysis)?;
    }
    let mut total_audio_secs = 0.0;
    for (file, _) in &sources {
        if let Some(seconds) = file.duration_seconds {
            total_audio_secs += seconds * rounds as f64;
        }
    }
    let total_tracks = sources.len() * rounds;
    let work = Some(u64::try_from(total_tracks).unwrap_or(u64::MAX));
    let measurement = measure_case(case, runs, work, Some("tracks"), ANALYZE_NOTES, || {
        for (file, path) in &sources {
            for _ in 0..rounds {
                let analysis = analyzer
                    .analyze_track(path)
                    .map_err(|error| format!("{}: analysis failed: {error}", file.id))?;
                verify_analysis(file, &analysis)?;
            }
        }
        Ok(())
    });
    let seconds_per_track = measurement.median_ns as f64 / 1e9 / total_tracks as f64;
    let realtime_factor = if measurement.median_ns == 0 {
        0.0
    } else {
        total_audio_secs / (measurement.median_ns as f64 / 1e9)
    };
    Ok(measurement_with_notes(
        measurement,
        format!(
            "{ANALYZE_NOTES}; tracks={total_tracks}; formats=flac,alac; audio={total_audio_secs:.1}s; median_seconds_per_track={seconds_per_track:.4}; realtime_factor={realtime_factor:.1}x; {}",
            peak_rss()
        ),
    ))
}

fn finding_kind(finding: &Finding) -> &'static str {
    match finding {
        Finding::Clipped { .. } => "Clipped",
        Finding::IntegrityMismatch => "IntegrityMismatch",
        Finding::Truncated { .. } => "Truncated",
        Finding::PossibleTranscode { .. } => "PossibleTranscode",
        Finding::PossibleUpscale { .. } => "PossibleUpscale",
        Finding::PossibleInflatedBitDepth { .. } => "PossibleInflatedBitDepth",
        Finding::Unreadable { .. } => "Unreadable",
    }
}

#[allow(clippy::cast_precision_loss)]
fn measure_analyze_long(
    workspace: &Workspace,
    case: &Case,
    runs: usize,
) -> Result<Measurement, String> {
    let path = ensure_long_fixture(workspace)?;
    let analyzer = SymphoniaFidelityAnalyzer::new();
    let warm = analyzer
        .analyze_track(&path)
        .map_err(|error| format!("long fixture warmup failed: {error}"))?;
    verify_long_analysis(&warm)?;
    let measurement = measure_case(
        case,
        runs,
        Some(3),
        Some("tracks"),
        ANALYZE_LONG_NOTES,
        || {
            for _ in 0..INSPECT_ROUNDS {
                let analysis = analyzer
                    .analyze_track(&path)
                    .map_err(|error| format!("long fixture analysis failed: {error}"))?;
                verify_long_analysis(&analysis)?;
            }
            Ok(())
        },
    );
    let seconds_per_track = measurement.median_ns as f64 / 1e9 / 3.0;
    let realtime_factor = if measurement.median_ns == 0 {
        0.0
    } else {
        (LONG_SECONDS as f64 * 3.0) / (measurement.median_ns as f64 / 1e9)
    };
    Ok(measurement_with_notes(
        measurement,
        format!(
            "{ANALYZE_LONG_NOTES}; tracks=3; seconds={LONG_SECONDS}; formats=wav; median_seconds_per_track={seconds_per_track:.4}; realtime_factor={realtime_factor:.1}x; {}",
            peak_rss()
        ),
    ))
}

#[allow(clippy::cast_precision_loss)]
fn verify_long_analysis(analysis: &riff_library::app::traits::TrackAnalysis) -> Result<(), String> {
    if analysis.status != FidelityStatus::Ready {
        return Err(format!(
            "long WAV status {:?}, expected Ready",
            analysis.status
        ));
    }
    let facts = &analysis.facts;
    if facts.codec != AudioCodec::Pcm
        || facts.sample_rate != LONG_SAMPLE_RATE
        || facts.channels != LONG_CHANNELS
        || facts.bit_depth != Some(16)
    {
        return Err(format!(
            "long WAV shape {:?}/{} Hz/{} ch/{:?} bit, expected pcm/44100/2/16",
            facts.codec, facts.sample_rate, facts.channels, facts.bit_depth
        ));
    }
    let seconds = facts.decoded_frames as f64 / f64::from(facts.sample_rate);
    if (seconds - LONG_SECONDS as f64).abs() > 1.0 {
        return Err(format!("long WAV decoded {seconds:.3}s, expected 180s"));
    }
    if facts.loudness_lufs.is_none_or(|value| !value.is_finite())
        || facts.true_peak_dbtp.is_none_or(|value| !value.is_finite())
        || facts
            .sample_peak_dbfs
            .is_none_or(|value| !value.is_finite())
        || facts.bandwidth_hz.is_none_or(|value| !value.is_finite())
    {
        return Err("long WAV facts lack finite loudness, peaks, or bandwidth".to_string());
    }
    if facts
        .expected_frames
        .is_some_and(|frames| frames < facts.decoded_frames)
    {
        return Err("long WAV decoded more frames than declared".to_string());
    }
    Ok(())
}

fn measurement_with_notes(measurement: Measurement, notes: String) -> Measurement {
    Measurement {
        notes,
        ..measurement
    }
}

fn copy_store(source: &Path, destination: &Path) -> Result<(), String> {
    std::fs::copy(source, destination).map_err(|error| {
        format!(
            "cannot copy fixture store {} to {}: {error}",
            source.display(),
            destination.display()
        )
    })?;
    Ok(())
}

fn copy_pass_fixture(fixture: &Path, destination: &Path) -> Result<(), String> {
    let fixture_dir = fixture
        .parent()
        .ok_or_else(|| "pass fixture has no parent directory".to_string())?;
    let scratch_dir = destination
        .parent()
        .ok_or_else(|| "scratch store has no parent directory".to_string())?;
    let source_audio = fixture_dir.join("audio");
    let destination_audio = scratch_dir.join("audio");
    std::fs::create_dir_all(&destination_audio)
        .map_err(|error| format!("cannot create {}: {error}", destination_audio.display()))?;
    for entry in std::fs::read_dir(&source_audio)
        .map_err(|error| format!("cannot read {}: {error}", source_audio.display()))?
    {
        let entry = entry.map_err(|error| format!("cannot read audio fixture entry: {error}"))?;
        if !entry
            .file_type()
            .map_err(|error| format!("cannot inspect audio fixture entry: {error}"))?
            .is_file()
        {
            continue;
        }
        std::fs::copy(entry.path(), destination_audio.join(entry.file_name()))
            .map_err(|error| format!("cannot copy pass audio fixture: {error}"))?;
    }
    copy_store(fixture, destination)?;
    let store = open_store(destination)?;
    store
        .with_connection(|conn| {
            conn.execute_batch("PRAGMA foreign_keys = OFF")?;
            conn.execute(
                "UPDATE tracks SET path = ?1 || substr(path, length('audio') + 1)
                 WHERE substr(path, 1, length('audio')) = 'audio'",
                rusqlite::params![destination_audio.to_string_lossy()],
            )?;
            conn.execute_batch("PRAGMA foreign_keys = ON")?;
            Ok(())
        })
        .map_err(|error| format!("cannot rebase copied pass fixture paths: {error}"))?;
    checkpoint(&store)?;
    Ok(())
}

fn checkpoint(store: &SqliteStore) -> Result<(), String> {
    store
        .with_connection(|conn| conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)"))
        .map_err(|error| format!("cannot checkpoint the store: {error}"))
}

fn ensure_pass_fixture(workspace: &Workspace, tracks: usize) -> Result<PathBuf, String> {
    let corpus = fidelity_corpus_dir()?;
    let manifest = load_manifest(&corpus)?;
    let marker = FixtureMarker::new("fidelity-pass", tracks).variant("real-audio-mix-v2");
    let dir = marker.ensure_in(workspace, |tmp| {
        let files = tmp.join("audio");
        std::fs::create_dir_all(&files)
            .map_err(|error| format!("cannot create {}: {error}", files.display()))?;
        let sources = [
            ("genuine_fullband_stereo_44k16", "fullband.flac"),
            ("genuine_hires_96k24", "hires.flac"),
            ("alac", "alac.m4a"),
            ("silent", "silent.flac"),
            ("clipped", "clipped.flac"),
            ("corrupt", "corrupt.flac"),
        ];
        let mut source_files = Vec::with_capacity(tracks);
        for index in 0..tracks {
            let (id, name) = sources[index % sources.len()];
            let file = manifest_by_id(&manifest, id)?;
            let unique_name = format!("{index:06}-{name}");
            std::fs::copy(corpus.join(&file.path), files.join(&unique_name))
                .map_err(|error| format!("cannot copy {}: {error}", file.path))?;
            source_files.push((unique_name, file.clone()));
        }
        let db_path = tmp.join("riff.sqlite3");
        let mut store = open_store(&db_path)?;
        for chunk_start in (0..tracks).step_by(PASS_STORAGE_BATCH) {
            let chunk_end = (chunk_start + PASS_STORAGE_BATCH).min(tracks);
            let batch: Vec<Track> = (chunk_start..chunk_end)
                .map(|index| {
                    let (name, _) = &source_files[index];
                    let path = PathBuf::from("audio").join(name);
                    Track::fresh_scan(
                        TrackId::from_path(&path),
                        path,
                        TrackMetadata::default(),
                        None,
                        None,
                        None,
                        None,
                    )
                })
                .collect();
            store
                .apply_scan_batch(&batch)
                .map_err(|error| format!("cannot seed pass fixture Tracks: {error}"))?;
        }
        checkpoint(&store)?;
        Ok(())
    })?;
    Ok(dir.join("riff.sqlite3"))
}

struct ExpectedPassCounts {
    ready: usize,
    silent: usize,
    failed: usize,
    flagged: usize,
}

fn expected_pass_counts(tracks: usize) -> ExpectedPassCounts {
    let silent = (0..tracks).filter(|index| index % 6 == 3).count();
    let failed = (0..tracks).filter(|index| index % 6 == 5).count();
    let flagged_ready = (0..tracks).filter(|index| index % 6 == 4).count();
    ExpectedPassCounts {
        ready: tracks - silent - failed,
        silent,
        failed,
        flagged: failed + flagged_ready,
    }
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn measure_pass(
    workspace: &Workspace,
    case: &Case,
    tracks: usize,
    runs: usize,
) -> Result<Measurement, String> {
    let fixture = ensure_pass_fixture(workspace, tracks)?;
    let mut samples = Vec::with_capacity(runs);
    let mut errors = 0usize;
    let mut last: Option<PassOutcome> = None;
    let expected = expected_pass_counts(tracks);
    for _ in 0..runs {
        match pass_trial(workspace, &fixture, tracks, &expected) {
            Ok(outcome) => {
                samples.push(outcome.elapsed_ns);
                last = Some(outcome);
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
    if let Some(outcome) = last {
        measurement = measurement.with_result_bytes(outcome.db_bytes);
        let seconds_per_track = measurement.median_ns as f64 / 1e9 / tracks as f64;
        let tracks_per_second = if measurement.median_ns == 0 {
            0
        } else {
            (tracks as f64 / (measurement.median_ns as f64 / 1e9)).round() as u64
        };
        measurement.notes = format!(
            "{PASS_NOTES}; tracks={tracks}; analyzed={}; skipped=0; failed={}; flagged={}; db_growth_bytes={}; db_growth_bytes_per_track={}; median_seconds_per_track={seconds_per_track:.4}; tracks_per_second={tracks_per_second}; batches={}; {}",
            outcome.report.analyzed,
            outcome.report.failed,
            outcome.report.flagged,
            outcome.growth,
            outcome.growth / tracks as u64,
            outcome.batches,
            peak_rss()
        );
    }
    Ok(measurement)
}

struct PassOutcome {
    elapsed_ns: u64,
    report: FidelityReport,
    batches: u64,
    db_bytes: u64,
    growth: u64,
}

fn pass_trial(
    workspace: &Workspace,
    fixture: &Path,
    tracks: usize,
    expected: &ExpectedPassCounts,
) -> Result<PassOutcome, String> {
    let dir = workspace.scratch_dir("perf-fidelity-pass-")?;
    let db_path = dir.path().join("riff.sqlite3");
    copy_pass_fixture(fixture, &db_path)?;
    let store = open_store(&db_path)?;
    let baseline = database_bytes(&db_path);
    let counted = CountingFidelityStore::new(store.clone());
    let fidelity_counter = counted.counters().upsert_fidelity_batch.clone();
    let pass = FidelityPass::new(
        Box::new(SymphoniaFidelityAnalyzer::new()),
        Box::new(FileSourceStamps::new()),
        Box::new(store.clone()) as Box<dyn LibraryQueryStore + Send>,
        Box::new(counted),
        std::sync::Arc::new(AlwaysAvailable),
    );
    let cancel = CancelToken::new();
    let budget = WorkBudget::default();
    let start = Instant::now();
    let report = pass.run(
        &FidelityCommand::LibraryWide { force: true },
        &cancel,
        &budget,
        &mut |_, _| {},
    );
    let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let batches = fidelity_counter.get();
    verify_pass_report(&store, &report, tracks, expected)?;
    checkpoint(&store)?;
    let db_bytes = database_bytes(&db_path);
    let growth = db_bytes.saturating_sub(baseline);
    if growth == 0 {
        return Err(format!(
            "fidelity pass wrote {tracks} Passports but the store did not grow"
        ));
    }
    Ok(PassOutcome {
        elapsed_ns,
        report,
        batches,
        db_bytes,
        growth,
    })
}

fn verify_pass_report(
    store: &SqliteStore,
    report: &FidelityReport,
    tracks: usize,
    expected: &ExpectedPassCounts,
) -> Result<(), String> {
    if !report.library_wide {
        return Err("fidelity pass report is not library-wide".to_string());
    }
    if report.skipped != 0 || report.cancelled {
        return Err(format!(
            "unexpected fidelity report state: skipped={} cancelled={} first_failure={:?}",
            report.skipped, report.cancelled, report.first_failure
        ));
    }
    if report.failed == 0 && report.first_failure.is_some() {
        return Err(format!(
            "fidelity report has no failed rows but carries first_failure={:?}",
            report.first_failure
        ));
    }
    let expected_analyzed = expected.ready + expected.silent;
    if report.analyzed != expected_analyzed
        || report.failed != expected.failed
        || report.flagged != expected.flagged
    {
        return Err(format!(
            "fidelity report analyzed={} failed={} flagged={}, expected {}/{}/{}",
            report.analyzed,
            report.failed,
            report.flagged,
            expected_analyzed,
            expected.failed,
            expected.flagged
        ));
    }
    let coverage = store
        .fidelity_coverage(FIDELITY_ANALYSIS_VERSION)
        .map_err(|error| format!("cannot read pass coverage: {error}"))?;
    let expected_coverage = FidelityCoverage {
        total: tracks,
        ready: expected.ready,
        silent: expected.silent,
        failed: expected.failed,
        flagged: expected.flagged,
        unanalyzed: 0,
    };
    if coverage != expected_coverage {
        return Err(format!(
            "pass coverage {coverage:?}, expected {expected_coverage:?}"
        ));
    }
    let flagged = store
        .flagged_page(FIDELITY_ANALYSIS_VERSION, ListingWindow::Start, tracks)
        .map_err(|error| format!("cannot read pass flagged rows: {error}"))?;
    if flagged.len() != expected.flagged {
        return Err(format!(
            "pass store has {} flagged rows, expected {}",
            flagged.len(),
            expected.flagged
        ));
    }
    let stamps = store
        .fidelity_stamps(FIDELITY_ANALYSIS_VERSION)
        .map_err(|error| format!("cannot read pass Passport stamps: {error}"))?;
    if stamps.len() != tracks {
        return Err(format!(
            "pass store has {} stored Passports, expected {tracks}",
            stamps.len()
        ));
    }
    for id in stamps.keys() {
        let row = store
            .track_fidelity(id)
            .map_err(|error| format!("cannot read stored Passport {}: {error}", id.0))?
            .ok_or_else(|| format!("stamped Track {} has no Passport", id.0))?;
        match row.status {
            FidelityStatus::Failed => {
                if row.facts.is_some() || row.error.is_none() {
                    return Err(format!("failed row {} has the wrong shape", row.path.0));
                }
            }
            FidelityStatus::Ready | FidelityStatus::Silent => {
                if row.facts.is_none() || row.error.is_some() {
                    return Err(format!("successful row {} has the wrong shape", row.path.0));
                }
            }
        }
    }
    Ok(())
}

pub fn run_fidelity_suite(
    _profile: Profile,
    cases: &[Case],
    runs: usize,
    workspace: &Workspace,
) -> Result<Vec<Measurement>, String> {
    let mut measurements = Vec::with_capacity(cases.len());
    for case in cases {
        let CaseKind::Fidelity(kind) = case.kind else {
            return Err(format!("{} does not belong to the fidelity suite", case.id));
        };
        let measurement = match kind {
            FidelityKind::Analyze { rounds } => measure_analyze(workspace, case, rounds, runs)?,
            FidelityKind::AnalyzeLong => measure_analyze_long(workspace, case, runs)?,
            FidelityKind::Pass { tracks } => measure_pass(workspace, case, tracks, runs)?,
            FidelityKind::ViewsFirstRead { tracks } => {
                measure_views_first_read(workspace, case, tracks, runs)?
            }
            FidelityKind::ViewsFlagged { tracks } => {
                measure_views_flagged(workspace, case, tracks, runs)?
            }
            FidelityKind::Inspect => measure_inspect(workspace, case, runs)?,
            FidelityKind::Storage { tracks } => measure_storage(workspace, case, tracks, runs),
        };
        measurements.push(measurement);
    }
    Ok(measurements)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SeedRowKind {
    Ready,
    Silent,
    Failed,
    Flagged,
    Unanalyzed,
}

fn seed_row_kind(index: usize) -> SeedRowKind {
    match index % 10 {
        0..=3 => SeedRowKind::Ready,
        4 => SeedRowKind::Silent,
        5 => SeedRowKind::Failed,
        6 => SeedRowKind::Flagged,
        _ => SeedRowKind::Unanalyzed,
    }
}

fn expected_views_coverage(tracks: usize) -> FidelityCoverage {
    let ready = (0..tracks)
        .filter(|index| {
            matches!(
                seed_row_kind(*index),
                SeedRowKind::Ready | SeedRowKind::Flagged
            )
        })
        .count();
    let silent = (0..tracks)
        .filter(|index| seed_row_kind(*index) == SeedRowKind::Silent)
        .count();
    let failed = (0..tracks)
        .filter(|index| seed_row_kind(*index) == SeedRowKind::Failed)
        .count();
    let flagged = (0..tracks)
        .filter(|index| seed_row_kind(*index) == SeedRowKind::Flagged)
        .count();
    FidelityCoverage {
        total: tracks,
        ready,
        silent,
        failed,
        flagged: failed + flagged,
        unanalyzed: (0..tracks)
            .filter(|index| seed_row_kind(*index) == SeedRowKind::Unanalyzed)
            .count(),
    }
}

fn fixture_root() -> PathBuf {
    PathBuf::from(crate::fixture::LIBRARY_ROOT)
}

fn fixture_track_path(index: usize) -> TrackId {
    TrackId::from_path(&crate::fixture::track_path(&fixture_root(), index))
}

fn base_facts() -> FidelityFacts {
    FidelityFacts {
        codec: AudioCodec::Flac,
        sample_rate: 44_100,
        channels: 2,
        bit_depth: Some(16),
        bitrate_bps: None,
        loudness_lufs: Some(-14.0),
        true_peak_dbtp: Some(-1.0),
        sample_peak_dbfs: Some(-1.2),
        loudness_range_lu: Some(6.0),
        plr_lu: Some(13.0),
        clipped_samples: 0,
        clipped_runs: 0,
        bandwidth_hz: Some(21_000.0),
        edge_db_per_octave: Some(35.0),
        dead_zone_share: Some(0.0),
        effective_bit_depth: Some(16),
        expected_frames: Some(264_600),
        decoded_frames: 264_600,
        integrity: IntegrityOutcome::Verified,
    }
}

fn silent_facts() -> FidelityFacts {
    FidelityFacts {
        codec: AudioCodec::Flac,
        sample_rate: 44_100,
        channels: 2,
        bit_depth: Some(16),
        bitrate_bps: None,
        loudness_lufs: None,
        true_peak_dbtp: None,
        sample_peak_dbfs: None,
        loudness_range_lu: None,
        plr_lu: None,
        clipped_samples: 0,
        clipped_runs: 0,
        bandwidth_hz: None,
        edge_db_per_octave: None,
        dead_zone_share: None,
        effective_bit_depth: None,
        expected_frames: Some(88_200),
        decoded_frames: 88_200,
        integrity: IntegrityOutcome::Verified,
    }
}

fn flagged_facts() -> FidelityFacts {
    FidelityFacts {
        clipped_samples: 412,
        clipped_runs: 7,
        ..base_facts()
    }
}

fn mask_for(status: FidelityStatus, facts: Option<&FidelityFacts>, error: Option<&str>) -> u64 {
    finding_mask(&FindingInput {
        status,
        facts,
        error,
    })
}

fn passport_row(
    path: &TrackId,
    status: FidelityStatus,
    facts: Option<FidelityFacts>,
    error: Option<String>,
) -> TrackFidelity {
    let finding_mask = mask_for(status, facts.as_ref(), error.as_deref());
    TrackFidelity {
        path: path.clone(),
        analysis_version: FIDELITY_ANALYSIS_VERSION,
        source_len: 1_000_000,
        source_mtime_nanos: 1_700_000_000_000_000_000,
        status,
        error,
        facts,
        computed_at_nanos: 1_700_000_001_000_000_000,
        finding_mask,
    }
}

struct ExpectedFlaggedRow {
    id: TrackId,
    status: FidelityStatus,
    error: Option<String>,
    finding_mask: u64,
    facts: Option<FidelityFacts>,
}

fn expected_flagged_rows(tracks: usize) -> Vec<ExpectedFlaggedRow> {
    let mut rows: Vec<ExpectedFlaggedRow> = (0..tracks)
        .filter_map(|index| {
            let kind = seed_row_kind(index);
            let (status, facts, error) = match kind {
                SeedRowKind::Failed => (
                    FidelityStatus::Failed,
                    None,
                    Some("fixture file could not be decoded".to_string()),
                ),
                SeedRowKind::Flagged => (FidelityStatus::Ready, Some(flagged_facts()), None),
                _ => return None,
            };
            let finding_mask = mask_for(status, facts.as_ref(), error.as_deref());
            Some(ExpectedFlaggedRow {
                id: fixture_track_path(index),
                status,
                error,
                finding_mask,
                facts,
            })
        })
        .collect();
    rows.sort_by(|left, right| left.id.0.cmp(&right.id.0));
    rows
}

fn seed_views_fixture_db(db_path: &Path, tracks: usize) -> Result<(), String> {
    let mut store = open_store(db_path)?;
    let root = fixture_root();
    for chunk_start in (0..tracks).step_by(PASS_STORAGE_BATCH) {
        let chunk_end = (chunk_start + PASS_STORAGE_BATCH).min(tracks);
        let batch: Vec<Track> = (chunk_start..chunk_end)
            .map(|index| synthetic_track(&root, index))
            .collect();
        store
            .apply_scan_batch(&batch)
            .map_err(|error| format!("cannot seed views fixture Tracks: {error}"))?;
        let mut rows = Vec::with_capacity(chunk_end - chunk_start);
        for index in chunk_start..chunk_end {
            let path = fixture_track_path(index);
            let row = match seed_row_kind(index) {
                SeedRowKind::Ready => {
                    passport_row(&path, FidelityStatus::Ready, Some(base_facts()), None)
                }
                SeedRowKind::Silent => {
                    passport_row(&path, FidelityStatus::Silent, Some(silent_facts()), None)
                }
                SeedRowKind::Failed => passport_row(
                    &path,
                    FidelityStatus::Failed,
                    None,
                    Some("fixture file could not be decoded".to_string()),
                ),
                SeedRowKind::Flagged => {
                    passport_row(&path, FidelityStatus::Ready, Some(flagged_facts()), None)
                }
                SeedRowKind::Unanalyzed => continue,
            };
            rows.push(row);
        }
        if !rows.is_empty() {
            store
                .upsert_fidelity_batch(&rows)
                .map_err(|error| format!("cannot seed views fixture Passports: {error}"))?;
        }
    }
    checkpoint(&store)?;
    Ok(())
}

fn ensure_views_fixture(workspace: &Workspace, tracks: usize) -> Result<PathBuf, String> {
    let marker = FixtureMarker::new("fidelity-views", tracks).variant("mixed-v1");
    let dir = marker.ensure_in(workspace, |tmp| {
        seed_views_fixture_db(&tmp.join("riff.sqlite3"), tracks)
    })?;
    Ok(dir.join("riff.sqlite3"))
}

fn views_over_store(store: &SqliteStore) -> SessionViews {
    SessionViews::new(
        Box::new(store.clone()) as Box<dyn LibraryQueryStore>,
        Box::new(store.clone()) as Box<dyn PlaylistStore>,
        Box::new(store.clone()) as Box<dyn FingerprintQueryStore>,
        Box::new(store.clone()) as Box<dyn FidelityStore>,
    )
}

fn verify_coverage(actual: FidelityCoverage, expected: FidelityCoverage) -> Result<(), String> {
    if actual != expected {
        return Err(format!(
            "fidelity coverage {actual:?}, expected {expected:?}"
        ));
    }
    Ok(())
}

fn selected_expected_read(tracks: usize) -> Result<(TrackId, TrackFidelityRead), String> {
    let index = (0..tracks)
        .find(|index| seed_row_kind(*index) == SeedRowKind::Flagged)
        .ok_or_else(|| "views fixture has no flagged Track".to_string())?;
    let path = fixture_track_path(index);
    let row = passport_row(&path, FidelityStatus::Ready, Some(flagged_facts()), None);
    let findings = findings(&FindingInput {
        status: row.status,
        facts: row.facts.as_ref(),
        error: row.error.as_deref(),
    });
    Ok((path, TrackFidelityRead { row, findings }))
}

fn measure_views_first_read(
    workspace: &Workspace,
    case: &Case,
    tracks: usize,
    runs: usize,
) -> Result<Measurement, String> {
    let fixture = ensure_views_fixture(workspace, tracks)?;
    let (selected_id, expected_read) = selected_expected_read(tracks)?;
    let expected_coverage = expected_views_coverage(tracks);
    let mut samples = Vec::with_capacity(runs);
    let mut warm_samples = Vec::with_capacity(runs);
    let mut errors = 0usize;
    let mut last: Option<FirstReadOutcome> = None;
    for _ in 0..runs {
        match first_read_trial(
            &fixture,
            tracks,
            &selected_id,
            &expected_read,
            expected_coverage,
        ) {
            Ok(outcome) => {
                samples.push(outcome.first_read_ns);
                warm_samples.push(outcome.warm_ns_per_call);
                last = Some(outcome);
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
        FIRST_READ_NOTES,
    );
    if let Some(outcome) = last {
        measurement = measurement.with_result_bytes(database_bytes(&fixture));
        let warm_median =
            crate::model::summarize(&warm_samples).map_or(0, |summary| summary.median);
        let coverage = outcome.coverage;
        measurement.notes = format!(
            "{FIRST_READ_NOTES}; tracks={tracks}; coverage_total={}; coverage_ready={}; coverage_silent={}; coverage_failed={}; coverage_flagged={}; coverage_unanalyzed={}; track_status={}; warm_reads_per_sample={VIEWS_WARM_CALLS}; warm_read_ns_per_call={warm_median}",
            coverage.total,
            coverage.ready,
            coverage.silent,
            coverage.failed,
            coverage.flagged,
            coverage.unanalyzed,
            outcome.status,
        );
    }
    Ok(measurement)
}

struct FirstReadOutcome {
    first_read_ns: u64,
    warm_ns_per_call: u64,
    coverage: FidelityCoverage,
    status: &'static str,
}

fn first_read_trial(
    fixture: &Path,
    _tracks: usize,
    selected_id: &TrackId,
    expected_read: &TrackFidelityRead,
    expected_coverage: FidelityCoverage,
) -> Result<FirstReadOutcome, String> {
    let store = open_store(fixture)?;
    let start = Instant::now();
    let views = views_over_store(&store);
    let read = views
        .track_fidelity(selected_id)
        .ok_or_else(|| "selected Track has no Passport".to_string())?;
    let coverage = views.fidelity_coverage();
    let first_read_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    if read != *expected_read {
        return Err(format!(
            "selected Passport {read:?}, expected {expected_read:?}"
        ));
    }
    verify_coverage(coverage, expected_coverage)?;
    let warm_start = Instant::now();
    let mut warm_read = read.clone();
    let mut warm_coverage = coverage;
    for _ in 0..VIEWS_WARM_CALLS {
        warm_read = std::hint::black_box(
            views
                .track_fidelity(selected_id)
                .ok_or_else(|| "warm selected Track has no Passport".to_string())?,
        );
        warm_coverage = std::hint::black_box(views.fidelity_coverage());
    }
    let warm_ns_per_call = u64::try_from(warm_start.elapsed().as_nanos()).unwrap_or(u64::MAX)
        / u64::try_from(VIEWS_WARM_CALLS).unwrap_or(1);
    if warm_read != *expected_read || warm_coverage != expected_coverage {
        return Err("warm Passport/coverage results changed".to_string());
    }
    Ok(FirstReadOutcome {
        first_read_ns,
        warm_ns_per_call,
        coverage,
        status: expected_read.row.status.as_str(),
    })
}

fn measure_views_flagged(
    workspace: &Workspace,
    case: &Case,
    tracks: usize,
    runs: usize,
) -> Result<Measurement, String> {
    let fixture = ensure_views_fixture(workspace, tracks)?;
    let expected = expected_flagged_rows(tracks);
    let expected_coverage = expected_views_coverage(tracks);
    let mut samples = Vec::with_capacity(runs);
    let mut warm_samples = Vec::with_capacity(runs);
    let mut errors = 0usize;
    let mut last: Option<FlaggedOutcome> = None;
    for _ in 0..runs {
        match flagged_trial(&fixture, &expected, expected_coverage) {
            Ok(outcome) => {
                samples.push(outcome.first_walk_ns);
                warm_samples.push(outcome.warm_walk_ns);
                last = Some(outcome);
            }
            Err(error) => {
                errors += 1;
                eprintln!("# {} trial failed: {error}", case.id);
            }
        }
    }
    let work = Some(u64::try_from(expected.len()).unwrap_or(u64::MAX));
    let mut measurement = Measurement::from_samples(
        case,
        samples,
        errors,
        runs,
        work,
        Some("rows"),
        FLAGGED_NOTES,
    );
    if let Some(outcome) = last {
        measurement = measurement.with_result_bytes(database_bytes(&fixture));
        let warm_median =
            crate::model::summarize(&warm_samples).map_or(0, |summary| summary.median);
        let warm_ns_per_row = if expected.is_empty() {
            0
        } else {
            warm_median / u64::try_from(expected.len()).unwrap_or(1)
        };
        let coverage = outcome.coverage;
        measurement.notes = format!(
            "{FLAGGED_NOTES}; tracks={tracks}; flagged={}; pages={}; page_size={}; coverage_total={}; coverage_ready={}; coverage_silent={}; coverage_failed={}; coverage_flagged={}; coverage_unanalyzed={}; warm_read_ns_per_call={warm_ns_per_row}",
            expected.len(),
            outcome.pages,
            outcome.page_size,
            coverage.total,
            coverage.ready,
            coverage.silent,
            coverage.failed,
            coverage.flagged,
            coverage.unanalyzed,
        );
    }
    Ok(measurement)
}

struct FlaggedOutcome {
    first_walk_ns: u64,
    warm_walk_ns: u64,
    pages: usize,
    page_size: usize,
    coverage: FidelityCoverage,
}

fn flagged_trial(
    fixture: &Path,
    expected: &[ExpectedFlaggedRow],
    expected_coverage: FidelityCoverage,
) -> Result<FlaggedOutcome, String> {
    let store = open_store(fixture)?;
    let mut views = views_over_store(&store);
    let start = Instant::now();
    let pages = walk_flagged(&mut views, expected)?;
    let first_walk_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    verify_coverage(views.flagged_coverage(), expected_coverage)?;
    let warm_start = Instant::now();
    let warm_pages = walk_flagged(&mut views, expected)?;
    let warm_walk_ns = u64::try_from(warm_start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    if warm_pages != pages {
        return Err(format!(
            "warm flagged walk pages {warm_pages}, expected {pages}"
        ));
    }
    let page_size = FLAGGED_WINDOW_SIZE;
    Ok(FlaggedOutcome {
        first_walk_ns,
        warm_walk_ns,
        pages,
        page_size,
        coverage: views.flagged_coverage(),
    })
}

fn walk_flagged(
    views: &mut SessionViews,
    expected: &[ExpectedFlaggedRow],
) -> Result<usize, String> {
    let mut seen = HashSet::new();
    for (index, expected_row) in expected.iter().enumerate() {
        let row = views.flagged_window(index).ok_or_else(|| {
            format!("flagged_window({index}) returned None before the expected end")
        })?;
        if !seen.insert(row.track.id.0.clone()) {
            return Err(format!(
                "flagged_window({index}) duplicated {}",
                row.track.id.0
            ));
        }
        if row.track.id != expected_row.id
            || row.status != expected_row.status
            || row.error != expected_row.error
            || row.finding_mask != expected_row.finding_mask
        {
            return Err(format!(
                "flagged row {index} was {:?}/{:?}/{:?}/mask {}, expected {:?}/{:?}/{:?}/mask {}",
                row.track.id,
                row.status,
                row.error,
                row.finding_mask,
                expected_row.id,
                expected_row.status,
                expected_row.error,
                expected_row.finding_mask
            ));
        }
        let read = views
            .track_fidelity(&row.track.id)
            .ok_or_else(|| format!("flagged row {} has no track_fidelity", row.track.id.0))?;
        if read.row.status != row.status
            || read.row.error != row.error
            || read.row.finding_mask != row.finding_mask
            || read.row.facts != expected_row.facts
        {
            return Err(format!(
                "flagged row {} disagrees with its Passport",
                row.track.id.0
            ));
        }
    }
    if views.flagged_window(expected.len()).is_some() {
        return Err(format!(
            "flagged_window({}) returned a row past the expected end",
            expected.len()
        ));
    }
    Ok(expected.len().div_ceil(FLAGGED_WINDOW_SIZE))
}

#[allow(clippy::cast_precision_loss)]
fn measure_inspect(workspace: &Workspace, case: &Case, runs: usize) -> Result<Measurement, String> {
    let path = ensure_long_fixture(workspace)?;
    let inspector = SymphoniaFidelityInspector::new();
    let id = TrackId::from_path(&path);
    let warm = inspector
        .inspect_track(&id)
        .map_err(|error| format!("inspection warmup failed: {error}"))?;
    verify_inspection(&warm, &id)?;
    let mut last: Option<InspectionShape> = None;
    let measurement = measure_case(case, runs, Some(3), Some("tracks"), INSPECT_NOTES, || {
        for _ in 0..INSPECT_ROUNDS {
            let inspection = inspector
                .inspect_track(&id)
                .map_err(|error| format!("inspection failed: {error}"))?;
            verify_inspection(&inspection, &id)?;
            last = Some(InspectionShape::from_inspection(&inspection));
        }
        Ok(())
    });
    let shape = last.ok_or_else(|| "no successful inspection sample".to_string())?;
    let seconds_per_track = measurement.median_ns as f64 / 1e9 / INSPECT_ROUNDS as f64;
    let realtime_factor = if measurement.median_ns == 0 {
        0.0
    } else {
        (LONG_SECONDS as f64 * INSPECT_ROUNDS as f64) / (measurement.median_ns as f64 / 1e9)
    };
    Ok(measurement_with_notes(
        measurement,
        format!(
            "{INSPECT_NOTES}; tracks={INSPECT_ROUNDS}; seconds={LONG_SECONDS}; grid_width={}; grid_height={}; grid_bytes={}; histogram_bins={}; median_seconds_per_track={seconds_per_track:.4}; realtime_factor={realtime_factor:.1}x",
            shape.width, shape.height, shape.bytes, shape.histogram_bins
        ),
    ))
}

struct InspectionShape {
    width: u16,
    height: u16,
    bytes: usize,
    histogram_bins: usize,
}

impl InspectionShape {
    fn from_inspection(inspection: &riff_backend::app::traits::TrackInspection) -> Self {
        Self {
            width: inspection.spectrogram.width,
            height: inspection.spectrogram.height,
            bytes: inspection.spectrogram.values.len(),
            histogram_bins: inspection.loudness_histogram.len(),
        }
    }
}

#[allow(clippy::cast_precision_loss)]
fn verify_inspection(
    inspection: &riff_backend::app::traits::TrackInspection,
    expected_id: &TrackId,
) -> Result<(), String> {
    if inspection.track_id != *expected_id {
        return Err(format!(
            "inspection track id {:?}, expected {:?}",
            inspection.track_id, expected_id
        ));
    }
    let grid = &inspection.spectrogram;
    if grid.width == 0
        || grid.height == 0
        || grid.width > MAX_SPECTROGRAM_WIDTH
        || grid.height > MAX_SPECTROGRAM_HEIGHT
        || grid.values.len() != usize::from(grid.width) * usize::from(grid.height)
    {
        return Err(format!(
            "invalid spectrogram shape {}x{} with {} values",
            grid.width,
            grid.height,
            grid.values.len()
        ));
    }
    if grid.max_frequency_hz != LONG_SAMPLE_RATE / 2 {
        return Err(format!(
            "inspection Nyquist {}, expected {}",
            grid.max_frequency_hz,
            LONG_SAMPLE_RATE / 2
        ));
    }
    if (grid.duration_secs - LONG_SECONDS as f32).abs() > 1.0 {
        return Err(format!(
            "inspection duration {:.3}s, expected {LONG_SECONDS}s",
            grid.duration_secs
        ));
    }
    if inspection.loudness_histogram.len() != LOUDNESS_HISTOGRAM_BINS {
        return Err(format!(
            "inspection histogram has {} bins, expected {LOUDNESS_HISTOGRAM_BINS}",
            inspection.loudness_histogram.len()
        ));
    }
    if inspection
        .loudness_histogram
        .iter()
        .all(|&count| count == 0)
    {
        return Err("inspection histogram is empty".to_string());
    }
    Ok(())
}

fn measure_storage(workspace: &Workspace, case: &Case, tracks: usize, runs: usize) -> Measurement {
    let mut samples = Vec::with_capacity(runs);
    let mut errors = 0usize;
    let mut last: Option<StorageOutcome> = None;
    for _ in 0..runs {
        match storage_trial(workspace, tracks) {
            Ok(outcome) => {
                samples.push(outcome.elapsed_ns);
                last = Some(outcome);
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
        STORAGE_NOTES,
    );
    if let Some(outcome) = last {
        measurement = measurement.with_result_bytes(outcome.total_bytes);
        measurement.notes = format!(
            "{STORAGE_NOTES}; tracks={tracks}; batch_size={STORAGE_BATCH_SIZE}; db_growth_bytes={}; db_growth_bytes_per_track={}; total_db_bytes={}",
            outcome.growth,
            outcome.growth / tracks as u64,
            outcome.total_bytes
        );
    }
    measurement
}

struct StorageOutcome {
    elapsed_ns: u64,
    growth: u64,
    total_bytes: u64,
}

fn storage_trial(workspace: &Workspace, tracks: usize) -> Result<StorageOutcome, String> {
    let dir = workspace.scratch_dir("perf-fidelity-storage-")?;
    let db_path = dir.path().join("riff.sqlite3");
    let mut store = open_store(&db_path)?;
    let root = fixture_root();
    for chunk_start in (0..tracks).step_by(PASS_STORAGE_BATCH) {
        let chunk_end = (chunk_start + PASS_STORAGE_BATCH).min(tracks);
        let batch: Vec<Track> = (chunk_start..chunk_end)
            .map(|index| synthetic_track(&root, index))
            .collect();
        store
            .apply_scan_batch(&batch)
            .map_err(|error| format!("cannot seed storage Tracks: {error}"))?;
    }
    checkpoint(&store)?;
    let baseline = database_bytes(&db_path);
    let facts = base_facts();
    let start = Instant::now();
    for chunk_start in (0..tracks).step_by(STORAGE_BATCH_SIZE) {
        let chunk_end = (chunk_start + STORAGE_BATCH_SIZE).min(tracks);
        let rows: Vec<TrackFidelity> = (chunk_start..chunk_end)
            .map(|index| {
                passport_row(
                    &fixture_track_path(index),
                    FidelityStatus::Ready,
                    Some(facts.clone()),
                    None,
                )
            })
            .collect();
        store
            .upsert_fidelity_batch(&rows)
            .map_err(|error| format!("cannot insert storage Passport batch: {error}"))?;
    }
    checkpoint(&store)?;
    let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let coverage = store
        .fidelity_coverage(FIDELITY_ANALYSIS_VERSION)
        .map_err(|error| format!("cannot read storage coverage: {error}"))?;
    if coverage.total != tracks
        || coverage.ready != tracks
        || coverage.silent != 0
        || coverage.failed != 0
        || coverage.flagged != 0
        || coverage.unanalyzed != 0
    {
        return Err(format!(
            "storage coverage {coverage:?}, expected all ready rows"
        ));
    }
    for index in 0..tracks {
        let id = fixture_track_path(index);
        let row = store
            .track_fidelity(&id)
            .map_err(|error| format!("cannot read storage row {}: {error}", id.0))?
            .ok_or_else(|| format!("storage row {} is missing", id.0))?;
        let expected = passport_row(&id, FidelityStatus::Ready, Some(facts.clone()), None);
        if row != expected {
            return Err(format!("storage row {} did not round-trip", id.0));
        }
    }
    let total_bytes = database_bytes(&db_path);
    let growth = total_bytes.saturating_sub(baseline);
    if growth == 0 {
        return Err(format!(
            "storage rows did not grow the database over {baseline} bytes"
        ));
    }
    Ok(StorageOutcome {
        elapsed_ns,
        growth,
        total_bytes,
    })
}
