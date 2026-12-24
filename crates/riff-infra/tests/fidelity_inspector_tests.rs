// Fidelity inspector tests: one decode of real files produces the bounded
// spectrogram grid and the 100 ms-grid short-term loudness histogram.
//
// Signals are written as IEEE-float WAVs from this crate so the expected
// histogram levels come from reference calibration (a stereo full-scale
// 1 kHz sine is 0 LUFS) rather than from the inspector itself.

use riff_infra::audio::SymphoniaFidelityAnalyzer;
use riff_infra::audio::SymphoniaFidelityInspector;
use riff_infra::audio::fidelity_inspector::{
    LOUDNESS_HISTOGRAM_BINS, MAX_SPECTROGRAM_HEIGHT, MAX_SPECTROGRAM_WIDTH,
};
use riff_library::app::errors::LibraryError;
use riff_library::infra::{FidelityAnalyzer, FidelityInspector};
use riff_persistence::track::TrackId;
use std::f64::consts::PI;
use std::path::{Path, PathBuf};

const AUDIO_FIXTURE_DIR: &str = "../../tests/fixtures/duplicate-detection/audio";

fn inspector() -> SymphoniaFidelityInspector {
    SymphoniaFidelityInspector::new()
}

fn track_id(path: &Path) -> TrackId {
    TrackId(path.to_string_lossy().into_owned())
}

fn fixture_audio(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(AUDIO_FIXTURE_DIR)
        .join(name)
}

fn write_wav_f32(path: &Path, sample_rate: u32, channels: u16, samples: &[f32]) {
    let block_align = channels * 4;
    let byte_rate = sample_rate * u32::from(block_align);
    let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let frames = u32::try_from(samples.len() / usize::from(channels)).expect("frames fit u32");
    let data_len = u32::try_from(data.len()).expect("test WAV data fits u32");
    let mut bytes = Vec::with_capacity(64 + data.len());
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&3u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&byte_rate.to_le_bytes());
    bytes.extend_from_slice(&block_align.to_le_bytes());
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(b"fact");
    bytes.extend_from_slice(&4u32.to_le_bytes());
    bytes.extend_from_slice(&frames.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.extend_from_slice(&data);
    let riff_len = u32::try_from(bytes.len() - 8).expect("test WAV fits u32");
    bytes[4..8].copy_from_slice(&riff_len.to_le_bytes());
    std::fs::write(path, bytes).unwrap();
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
fn sine_f32(
    sample_rate: u32,
    channels: u16,
    seconds: f64,
    frequency: f64,
    amplitude: f64,
) -> Vec<f32> {
    let frames = (seconds * f64::from(sample_rate)).round() as usize;
    let channels_usize = usize::from(channels);
    let mut samples = Vec::with_capacity(frames * channels_usize);
    for frame in 0..frames {
        let t = frame as f64 / f64::from(sample_rate);
        let value = (amplitude * (2.0 * PI * frequency * t).sin()) as f32;
        for _ in 0..channels_usize {
            samples.push(value);
        }
    }
    samples
}

fn write_sine(
    path: &Path,
    sample_rate: u32,
    channels: u16,
    seconds: f64,
    frequency: f64,
    amplitude: f64,
) {
    let samples = sine_f32(sample_rate, channels, seconds, frequency, amplitude);
    write_wav_f32(path, sample_rate, channels, &samples);
}

fn assert_fidelity_error(error: &LibraryError, path: &Path) {
    match error {
        LibraryError::Fidelity(message) => {
            let path_text = path.display().to_string();
            assert!(
                message.contains(&path_text),
                "the error must name the path {path_text}: {message}"
            );
            let reason = message
                .strip_prefix(&path_text)
                .unwrap_or("")
                .trim_start_matches([':', ' ']);
            assert!(
                !reason.is_empty(),
                "the error must name a reason: {message}"
            );
        }
        other => panic!("expected LibraryError::Fidelity, got {other:?}"),
    }
}

#[test]
fn test_inspector_is_send_sync_and_reusable() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SymphoniaFidelityInspector>();

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reusable.wav");
    write_sine(&path, 44_100, 1, 1.0, 1_000.0, 0.5);
    let id = track_id(&path);
    let inspector = inspector();
    let first = inspector.inspect_track(&id).expect("first inspection");
    let second = inspector.inspect_track(&id).expect("second inspection");
    assert_eq!(first, second);
}

#[test]
fn test_grid_bounds_values_and_axes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("grid.wav");
    let sample_rate = 48_000;
    write_sine(&path, sample_rate, 1, 2.0, 1_000.0, 1.0);
    let id = track_id(&path);

    let inspection = inspector().inspect_track(&id).expect("inspect 2s tone");
    assert_eq!(inspection.track_id, id);
    let grid = &inspection.spectrogram;
    assert!(grid.width >= 1 && grid.width <= MAX_SPECTROGRAM_WIDTH);
    assert!(grid.height >= 1 && grid.height <= MAX_SPECTROGRAM_HEIGHT);
    assert_eq!(grid.height, MAX_SPECTROGRAM_HEIGHT);
    assert_eq!(
        grid.values.len(),
        usize::from(grid.width) * usize::from(grid.height),
        "the grid is width * height row-major cells"
    );
    assert_eq!(grid.max_frequency_hz, sample_rate / 2);
    assert!(
        (grid.duration_secs - 2.0).abs() < 0.01,
        "decoded duration should be about 2 s, got {}",
        grid.duration_secs
    );
    assert!(
        grid.values.iter().any(|&value| value > 200),
        "a full-scale tone should reach near the top of the intensity range"
    );
    assert_eq!(inspection.loudness_histogram.len(), LOUDNESS_HISTOGRAM_BINS);
}

#[test]
fn test_grid_rows_run_low_to_high_frequency() {
    let dir = tempfile::tempdir().unwrap();
    let low_path = dir.path().join("low.wav");
    let high_path = dir.path().join("high.wav");
    let sample_rate = 48_000;
    write_sine(&low_path, sample_rate, 1, 1.0, 500.0, 1.0);
    write_sine(&high_path, sample_rate, 1, 1.0, 8_000.0, 1.0);

    let peak_row = |path: &Path| {
        let id = track_id(path);
        let inspection = inspector().inspect_track(&id).expect("inspect tone");
        let grid = &inspection.spectrogram;
        let width = usize::from(grid.width);
        let height = usize::from(grid.height);
        (0..height)
            .map(|row| {
                (0..width)
                    .map(|column| grid.values[row * width + column])
                    .max()
                    .unwrap_or(0)
            })
            .enumerate()
            .max_by_key(|&(_, value)| value)
            .map(|(row, _)| row)
            .expect("a non-empty grid")
    };

    let low_row = peak_row(&low_path);
    let high_row = peak_row(&high_path);
    assert!(
        high_row > low_row,
        "row-major grid should run low to high frequency: low {low_row}, high {high_row}"
    );
    let height = usize::from(MAX_SPECTROGRAM_HEIGHT);
    assert!(
        low_row < height / 8,
        "a 500 Hz tone belongs in the low-frequency rows, got row {low_row}"
    );
    assert!(
        high_row > height / 4,
        "an 8 kHz tone belongs above the low-frequency rows, got row {high_row}"
    );
}

#[test]
#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
fn test_band_limited_cutoff_agrees_with_analyzer_within_one_row() {
    let dir = tempfile::tempdir().unwrap();
    for (sample_rate, frequency) in [(44_100u32, 1_000.0_f64), (48_000, 3_000.0)] {
        let path = dir.path().join(format!("tone_{sample_rate}.wav"));
        write_sine(&path, sample_rate, 1, 3.0, frequency, 1.0);

        let analyzer_bandwidth = SymphoniaFidelityAnalyzer::new()
            .analyze_track(&path)
            .expect("analyze tone")
            .facts
            .bandwidth_hz
            .expect("bandwidth");
        let id = track_id(&path);
        let grid = inspector()
            .inspect_track(&id)
            .expect("inspect tone")
            .spectrogram;

        let width = usize::from(grid.width);
        let height = usize::from(grid.height);
        let value_to_db = |value: u8| -90.0 + f64::from(value) / 255.0 * 90.0;
        let row_db: Vec<f64> = (0..height)
            .map(|row| {
                let max_value = (0..width)
                    .map(|column| grid.values[row * width + column])
                    .max()
                    .unwrap_or(0);
                value_to_db(max_value)
            })
            .collect();
        let peak_db = row_db.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let cutoff_db = peak_db - 60.0;
        let cutoff_row = row_db
            .iter()
            .rposition(|&db| db >= cutoff_db)
            .expect("a row passes the cutoff threshold");

        let row_width_hz = f64::from(grid.max_frequency_hz) / f64::from(grid.height);
        let expected_row = (analyzer_bandwidth / row_width_hz).floor() as i32;
        assert!(
            (cutoff_row as i32 - expected_row).abs() <= 1,
            "sr {sample_rate}: inspector cutoff row {cutoff_row} ({} Hz) vs analyzer bandwidth {analyzer_bandwidth} Hz (row {expected_row}, row width {row_width_hz} Hz)",
            f64::from(cutoff_row as u32) * row_width_hz
        );
    }
}

#[test]
fn test_long_track_caps_grid_at_1024_columns() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.wav");
    // 50 s at 48 kHz is over 1100 STFT frames, beyond the 1024-column cap.
    let sample_rate = 48_000_u32;
    let seconds = 50_u32;
    write_sine(&path, sample_rate, 1, f64::from(seconds), 1_000.0, 0.2);
    let id = track_id(&path);
    let inspection = inspector().inspect_track(&id).expect("inspect long tone");
    let grid = &inspection.spectrogram;
    assert!(grid.width <= MAX_SPECTROGRAM_WIDTH);
    assert_eq!(
        grid.values.len(),
        usize::from(grid.width) * usize::from(grid.height)
    );
    // Uniform time buckets: 50 s at 48 kHz is about 1172 STFT frames, so
    // ceil(1172 / 1024) = 2 frames per column and about 586 columns. The old
    // halving fallback left earlier columns coarser and produced ~659.
    let expected_frames = u64::from(sample_rate) * u64::from(seconds);
    let total_stft_frames = expected_frames.div_ceil(2048);
    let span = total_stft_frames
        .div_ceil(u64::from(MAX_SPECTROGRAM_WIDTH))
        .max(1);
    let expected_width = u32::try_from(total_stft_frames.div_ceil(span)).expect("fits u32");
    assert!(
        u32::from(grid.width).abs_diff(expected_width) <= 1,
        "a long track uses uniform time buckets: width {} vs expected {expected_width}",
        grid.width
    );
}

#[test]
fn test_silent_gap_keeps_uniform_floor_columns_between_tones() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gap.wav");
    let sample_rate = 48_000;
    let mut samples = sine_f32(sample_rate, 1, 0.5, 1_000.0, 1.0);
    // One second of digital silence between two half-second tones.
    let silence = usize::try_from(sample_rate).expect("sample rate fits usize");
    samples.resize(samples.len() + silence, 0.0);
    samples.extend_from_slice(&sine_f32(sample_rate, 1, 0.5, 1_000.0, 1.0));
    write_wav_f32(&path, sample_rate, 1, &samples);
    let id = track_id(&path);
    let inspection = inspector()
        .inspect_track(&id)
        .expect("inspect gapped tones");
    let grid = &inspection.spectrogram;
    let width = usize::from(grid.width);
    let height = usize::from(grid.height);
    assert_eq!(grid.values.len(), width * height);
    // 2 s at 48 kHz is 96000 frames: about 45-47 STFT frames, all of them
    // columns at span 1, including the silent middle frames.
    assert!(
        (45..=47).contains(&width),
        "silent frames keep their time columns: width {width}"
    );
    let energies: Vec<u8> = (0..width)
        .map(|column| {
            (0..height)
                .map(|row| grid.values[row * width + column])
                .max()
                .unwrap_or(0)
        })
        .collect();
    assert!(
        energies.first().is_some_and(|&value| value > 0),
        "the leading tone lights the opening columns"
    );
    assert!(
        energies.last().is_some_and(|&value| value > 0),
        "the trailing tone lights the closing columns"
    );
    let first_active = energies
        .iter()
        .position(|&value| value > 0)
        .expect("leading tone");
    let last_active = energies
        .iter()
        .rposition(|&value| value > 0)
        .expect("trailing tone");
    let mut longest_gap = 0;
    let mut gap_start = 0;
    let mut current = 0;
    for (index, &value) in energies[first_active..=last_active].iter().enumerate() {
        if value == 0 {
            if current == 0 {
                gap_start = first_active + index;
            }
            current += 1;
            longest_gap = longest_gap.max(current);
        } else {
            current = 0;
        }
    }
    assert!(
        longest_gap >= width / 3,
        "the silent middle keeps floor columns: longest gap {longest_gap} of width {width}"
    );
    assert!(
        gap_start > 0 && gap_start + longest_gap < width,
        "the gap sits between the two tones: start {gap_start}, length {longest_gap}, width {width}"
    );
}

#[test]
fn test_silent_track_returns_zeroed_grid_and_histogram() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("silence.wav");
    let samples = vec![0.0_f32; 44_100 * 2];
    write_wav_f32(&path, 44_100, 1, &samples);
    let id = track_id(&path);

    let inspection = inspector().inspect_track(&id).expect("inspect silence");
    assert_eq!(inspection.track_id, id);
    let grid = &inspection.spectrogram;
    assert!(grid.width >= 1 && grid.width <= MAX_SPECTROGRAM_WIDTH);
    assert!(grid.height >= 1 && grid.height <= MAX_SPECTROGRAM_HEIGHT);
    assert_eq!(
        grid.values.len(),
        usize::from(grid.width) * usize::from(grid.height)
    );
    assert!(
        grid.values.iter().all(|&value| value == 0),
        "silence grid is zeroed"
    );
    assert_eq!(grid.max_frequency_hz, 22_050);
    assert!((grid.duration_secs - 2.0).abs() < 0.01);
    assert_eq!(inspection.loudness_histogram.len(), LOUDNESS_HISTOGRAM_BINS);
    assert!(
        inspection
            .loudness_histogram
            .iter()
            .all(|&count| count == 0),
        "silence histogram is zeroed"
    );
}

#[test]
fn test_loudness_histogram_bins_and_absolute_gate() {
    let dir = tempfile::tempdir().unwrap();

    // A stereo 1 kHz sine at peak dBFS measures the same LUFS level; a 4 s
    // signal yields 11 short-term values on the 100 ms grid starting at 3 s.
    let inspect_level = |name: &str, level_db: f64| {
        let path = dir.path().join(format!("{name}.wav"));
        let amplitude = 10f64.powf(level_db / 20.0);
        write_sine(&path, 44_100, 2, 4.0, 1_000.0, amplitude);
        let id = track_id(&path);
        inspector()
            .inspect_track(&id)
            .expect("inspect histogram signal")
            .loudness_histogram
    };

    let near_floor = inspect_level("minus_60", -60.0);
    assert_eq!(
        near_floor.iter().copied().map(u32::from).sum::<u32>(),
        11,
        "a 4 s grid samples short-term loudness every 100 ms from 3 s"
    );
    assert_eq!(near_floor[0], 11, "values below -60 LUFS land in bin 0");

    let below_60 = inspect_level("minus_65", -65.0);
    assert_eq!(
        below_60[0], 11,
        "values below -60 but above the -70 LUFS gate land in bin 0"
    );

    let below_gate = inspect_level("minus_75", -75.0);
    assert_eq!(
        below_gate.iter().copied().map(u32::from).sum::<u32>(),
        0,
        "values below the -70 LUFS absolute gate are excluded"
    );

    let mid = inspect_level("minus_39_75", -39.75);
    assert_eq!(mid[40], 11, "-39.75 LUFS maps into the bin-40 interval");

    let at_zero = inspect_level("zero", 0.0);
    assert_eq!(
        at_zero[LOUDNESS_HISTOGRAM_BINS - 1],
        11,
        "0 LUFS maps into the last bin"
    );

    let above_zero = inspect_level("plus_2", 2.0);
    assert_eq!(
        above_zero[LOUDNESS_HISTOGRAM_BINS - 1],
        11,
        "values above 0 LUFS clamp into the last bin"
    );
}

#[test]
fn test_decode_failures_return_typed_fidelity_errors() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.flac");
    let missing_err = inspector()
        .inspect_track(&track_id(&missing))
        .expect_err("a missing file must fail");
    assert_fidelity_error(&missing_err, &missing);

    let unsupported = dir.path().join("not_audio.wav");
    std::fs::write(&unsupported, b"this is not a RIFF wave file").unwrap();
    let unsupported_err = inspector()
        .inspect_track(&track_id(&unsupported))
        .expect_err("an unsupported file must fail");
    assert_fidelity_error(&unsupported_err, &unsupported);

    let corrupt = fixture_audio("corrupt.mp3");
    let corrupt_err = inspector()
        .inspect_track(&track_id(&corrupt))
        .expect_err("the corrupt fixture must fail");
    assert_fidelity_error(&corrupt_err, &corrupt);
}
