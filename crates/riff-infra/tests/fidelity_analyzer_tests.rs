// Fidelity analyzer tests: one decode of real files produces every Passport
// fact under the BS.1770 / EBU Tech 3342 / STFT measurement rules.
//
// Signals are written as real PCM or IEEE-float WAVs from this crate so the
// expected dB values come from reference calibration (a full-scale sine is
// −3.01 LUFS mono) rather than from the analyzer itself. FLAC integrity uses
// the committed duplicate-detection fixtures; the Mismatch and NoChecksum
// fixtures are deterministic copies with the STREAMINFO MD5 flipped or zeroed.
//
// Run: cargo test -p riff-infra --test integration fidelity_analyzer_tests

use super::*;
use riff_infra::audio::SymphoniaFidelityAnalyzer;
use riff_infra::audio::fidelity_analyzer::{STFT_FRAME_SIZE, StftForward};
use riff_library::infra::FidelityAnalyzer;
use riff_persistence::fidelity::{AudioCodec, FidelityFacts, FidelityStatus, IntegrityOutcome};
use std::f64::consts::PI;
use std::path::Path;

fn analyzer() -> SymphoniaFidelityAnalyzer {
    SymphoniaFidelityAnalyzer::new()
}

fn write_wav(
    path: &Path,
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
    format_tag: u16,
    data: &[u8],
    fact_frames: Option<u32>,
) {
    let block_align = channels * (bits_per_sample / 8);
    let byte_rate = sample_rate * u32::from(block_align);
    let mut bytes = Vec::with_capacity(64 + data.len());
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&format_tag.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&byte_rate.to_le_bytes());
    bytes.extend_from_slice(&block_align.to_le_bytes());
    bytes.extend_from_slice(&bits_per_sample.to_le_bytes());
    if let Some(frames) = fact_frames {
        bytes.extend_from_slice(b"fact");
        bytes.extend_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(&frames.to_le_bytes());
    }
    bytes.extend_from_slice(b"data");
    let data_len = u32::try_from(data.len()).expect("test WAV data fits u32");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.extend_from_slice(data);
    let riff_len = u32::try_from(bytes.len() - 8).expect("test WAV fits u32");
    bytes[4..8].copy_from_slice(&riff_len.to_le_bytes());
    std::fs::write(path, bytes).unwrap();
}

fn write_pcm16(path: &Path, sample_rate: u32, channels: u16, samples: &[i16]) {
    let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    write_wav(path, sample_rate, channels, 16, 1, &data, None);
}

fn write_pcm24(path: &Path, sample_rate: u32, channels: u16, samples: &[i32]) {
    let mut data = Vec::with_capacity(samples.len() * 3);
    for &sample in samples {
        let bytes = sample.to_le_bytes();
        data.extend_from_slice(&bytes[..3]);
    }
    write_wav(path, sample_rate, channels, 24, 1, &data, None);
}

fn write_wav_f32(path: &Path, sample_rate: u32, channels: u16, samples: &[f32]) {
    let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let frames = u32::try_from(samples.len() / usize::from(channels)).expect("frames fit u32");
    write_wav(path, sample_rate, channels, 32, 3, &data, Some(frames));
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
fn sine_i16(
    sample_rate: u32,
    channels: u16,
    seconds: f64,
    frequency: f64,
    amplitude: f64,
) -> Vec<i16> {
    let frames = (seconds * f64::from(sample_rate)).round() as usize;
    let channels_usize = usize::from(channels);
    let mut samples = Vec::with_capacity(frames * channels_usize);
    for frame in 0..frames {
        let t = frame as f64 / f64::from(sample_rate);
        let value = amplitude * (2.0 * PI * frequency * t).sin();
        let sample = (value * 32_767.0).round().clamp(-32_768.0, 32_767.0) as i16;
        for _ in 0..channels_usize {
            samples.push(sample);
        }
    }
    samples
}

#[test]
fn test_analyzer_is_send_sync_and_reusable_across_tracks() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SymphoniaFidelityAnalyzer>();

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reusable.wav");
    let samples = sine_i16(44_100, 1, 0.5, 1_000.0, 0.5);
    write_pcm16(&path, 44_100, 1, &samples);

    let analyzer = analyzer();
    let first = analyzer.analyze_track(&path).expect("first analysis");
    let second = analyzer.analyze_track(&path).expect("second analysis");
    assert_eq!(first, second);
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn test_stft_half_spectrum_has_2049_bins_and_expected_peaks() {
    let stft = StftForward::new();
    assert_eq!(STFT_FRAME_SIZE, 4096);
    assert_eq!(stft.bins(), 2049);

    let mut output = vec![realfft::num_complex::Complex64::new(0.0, 0.0); stft.bins()];
    let mut scratch = vec![realfft::num_complex::Complex64::new(0.0, 0.0); stft.scratch_len()];

    // A constant frame carries energy in DC only.
    let mut dc = vec![1.0_f64; STFT_FRAME_SIZE];
    stft.transform(&mut dc, &mut output, &mut scratch)
        .expect("DC transform");
    assert!(output[0].re > 4095.0, "DC bin should hold the frame sum");
    for (bin, value) in output.iter().enumerate().skip(1) {
        assert!(
            value.norm() < 1e-6,
            "DC must appear only in bin 0, got bin {bin} = {value:?}"
        );
    }

    // A known sine at bin 100 peaks in bin 100.
    let bin = 100usize;
    let mut sine: Vec<f64> = (0..STFT_FRAME_SIZE)
        .map(|n| (2.0 * PI * bin as f64 * n as f64 / STFT_FRAME_SIZE as f64).sin())
        .collect();
    stft.transform(&mut sine, &mut output, &mut scratch)
        .expect("sine transform");
    let peak_bin = output
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.norm().partial_cmp(&b.norm()).unwrap())
        .map(|(index, _)| index)
        .unwrap();
    assert_eq!(peak_bin, bin, "a sine at bin 100 must peak in bin 100");
}

#[test]
fn test_spectrum_facts_are_measured_from_the_single_streamed_stft() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tone_1khz.wav");
    write_pcm16(&path, 44_100, 1, &sine_i16(44_100, 1, 4.0, 1_000.0, 0.5));
    let analysis = analyzer()
        .analyze_track(&path)
        .expect("a 1 kHz tone analyzes");
    let facts = analysis.facts;

    let cutoff = facts
        .cutoff_hz
        .expect("the peak-relative cutoff is measured");
    assert!(
        (900.0..=1_200.0).contains(&cutoff),
        "a 1 kHz tone's cutoff sits near 1 kHz, got {cutoff}"
    );
    let stability = facts
        .cutoff_stability_share
        .expect("the cutoff stability is measured");
    assert!(
        stability >= 0.99,
        "a steady tone keeps its highest hot bin in one bucket, got {stability}"
    );
    let spread = facts
        .cutoff_spread_khz
        .expect("the cutoff spread is measured");
    assert!(
        spread <= 0.5,
        "one 0.5 kHz bucket spans at most 0.5 kHz, got {spread}"
    );
    let holes = facts
        .spectral_hole_density
        .expect("the spectral-hole density is measured");
    assert!(
        (0.0..=0.1).contains(&holes),
        "a single tone creates no spectral holes, got {holes}"
    );
    assert!(
        facts.resample_fingerprint.is_none(),
        "a 1 kHz tone's cutoff matches neither half nor quarter of the sample rate"
    );
}

#[test]
fn test_full_scale_sine_measures_expected_loudness_and_peaks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("full_scale_1khz.wav");
    let samples = sine_i16(44_100, 1, 5.0, 1_000.0, 1.0);
    write_pcm16(&path, 44_100, 1, &samples);

    let analysis = analyzer().analyze_track(&path).expect("analyze sine");
    assert_eq!(analysis.status, FidelityStatus::Ready);
    let f = &analysis.facts;
    assert_eq!(f.codec, AudioCodec::Pcm);
    assert_eq!(f.sample_rate, 44_100);
    assert_eq!(f.channels, 1);
    assert_eq!(f.bit_depth, Some(16));
    assert_eq!(f.bitrate_bps, None);
    assert_eq!(f.expected_frames, Some(220_500));
    assert_eq!(f.decoded_frames, 220_500);
    assert_eq!(f.integrity, IntegrityOutcome::NotApplicable);

    let loudness = f.loudness_lufs.expect("integrated loudness");
    assert!(
        (loudness - (-3.01)).abs() < 0.1,
        "a mono full-scale 1 kHz sine is -3.01 LUFS, got {loudness}"
    );
    let true_peak = f.true_peak_dbtp.expect("true peak");
    assert!(
        true_peak.abs() < 0.15,
        "a full-scale sine's true peak is about 0 dBTP, got {true_peak}"
    );
    let sample_peak = f.sample_peak_dbfs.expect("sample peak");
    assert!(
        sample_peak.abs() < 0.02,
        "a full-scale sine's sample peak is about 0 dBFS, got {sample_peak}"
    );
    let lra = f
        .loudness_range_lu
        .expect("a 5 s steady signal has enough short-term blocks for LRA");
    assert!(
        lra.abs() < 0.5,
        "steady sine LRA should be near 0 LU, got {lra}"
    );
    let plr = f.plr_lu.expect("PLR");
    assert!((plr - (true_peak - loudness)).abs() < 1e-9);
    let bandwidth = f.bandwidth_hz.expect("bandwidth");
    assert!(
        (900.0..=1_500.0).contains(&bandwidth),
        "1 kHz sine bandwidth should sit near 1 kHz, got {bandwidth}"
    );
}

#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn write_intersample_peak(path: &Path, sample_rate: u32, amplitude: f64) {
    // fs/4 sine at 45 degrees: samples sit at amplitude/sqrt(2) (-3.01 dB) while
    // the continuous waveform peaks at amplitude halfway between samples.
    let frames = usize::try_from(sample_rate).expect("1 second fits usize");
    let samples: Vec<f32> = (0..frames)
        .map(|n| {
            let phase = PI / 4.0 + (PI / 2.0) * (n as f64);
            (amplitude * phase.sin()) as f32
        })
        .collect();
    write_wav_f32(path, sample_rate, 1, &samples);
}

#[test]
fn test_intersample_peaks_oversampled_at_44_1_and_48_khz() {
    for sample_rate in [44_100u32, 48_000] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("intersample_{sample_rate}.wav"));
        write_intersample_peak(&path, sample_rate, 1.1);

        let analysis = analyzer()
            .analyze_track(&path)
            .expect("analyze intersample signal");
        assert_eq!(analysis.status, FidelityStatus::Ready);
        let f = &analysis.facts;
        assert_eq!(f.codec, AudioCodec::Pcm);
        assert_eq!(f.sample_rate, sample_rate);
        assert_eq!(f.bit_depth, None, "float WAV declares no sample width");
        assert_eq!(
            f.effective_bit_depth, None,
            "float samples have no integer path"
        );

        let sample_peak = f.sample_peak_dbfs.expect("sample peak");
        let true_peak = f.true_peak_dbtp.expect("true peak");
        assert!(
            true_peak > sample_peak + 1.0,
            "sr {sample_rate}: true peak {true_peak} must exceed sample peak {sample_peak}"
        );
        assert!(
            true_peak > 0.0,
            "sr {sample_rate}: intersample peak {true_peak} can exceed 0 dBTP"
        );
        assert_eq!(f.clipped_samples, 0);
    }
}

#[test]
fn test_true_peak_equals_sample_peak_at_192_khz() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("intersample_192000.wav");
    write_intersample_peak(&path, 192_000, 1.1);

    let analysis = analyzer()
        .analyze_track(&path)
        .expect("analyze 192k signal");
    let f = &analysis.facts;
    let sample_peak = f.sample_peak_dbfs.expect("sample peak");
    let true_peak = f.true_peak_dbtp.expect("true peak");
    assert!(
        (true_peak - sample_peak).abs() < 1e-12,
        "192 kHz is not oversampled, so true peak {true_peak} equals sample peak {sample_peak}"
    );
    assert!(
        (sample_peak - (-2.18)).abs() < 0.1,
        "sample peak of the 0.78-amplitude fs/4 sine should be about -2.18 dBFS, got {sample_peak}"
    );
}

fn assert_silent_facts(f: &FidelityFacts, expected_frames: u64) {
    assert_eq!(f.loudness_lufs, None);
    assert_eq!(f.true_peak_dbtp, None);
    assert_eq!(f.sample_peak_dbfs, None);
    assert_eq!(f.loudness_range_lu, None);
    assert_eq!(f.plr_lu, None);
    assert_eq!(f.clipped_samples, 0);
    assert_eq!(f.clipped_runs, 0);
    assert_eq!(f.bandwidth_hz, None);
    assert_eq!(f.edge_db_per_octave, None);
    assert_eq!(f.dead_zone_share, None);
    assert_eq!(f.effective_bit_depth, None);
    assert_eq!(f.expected_frames, Some(expected_frames));
    assert_eq!(f.decoded_frames, expected_frames);
}

#[test]
fn test_silence_is_silent_with_unset_signal_facts_and_zero_clipping() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("silence.wav");
    let samples = vec![0i16; 44_100 * 2];
    write_pcm16(&path, 44_100, 1, &samples);

    let analysis = analyzer().analyze_track(&path).expect("analyze silence");
    assert_eq!(analysis.status, FidelityStatus::Silent);
    let f = &analysis.facts;
    assert_eq!(f.codec, AudioCodec::Pcm);
    assert_eq!(f.sample_rate, 44_100);
    assert_eq!(f.channels, 1);
    assert_eq!(f.bit_depth, Some(16));
    assert_eq!(f.bitrate_bps, None);
    assert_eq!(f.integrity, IntegrityOutcome::NotApplicable);
    assert_silent_facts(f, 88_200);
}

#[test]
fn test_clipping_counts_samples_and_runs_per_channel_at_the_three_sample_boundary() {
    // 16-bit full scale is 32768: 32736/32768 = 0.99902 is at or above 0.999,
    // 32735/32768 = 0.99899 is below it. Each channel carries independent runs;
    // the run boundary is exactly three consecutive clipped samples.
    const FRAMES: usize = 64;
    let mut left = [1_000i16; FRAMES];
    let mut right = [1_000i16; FRAMES];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clipping.wav");

    // Left: run of 2 (no run), run of 3 (boundary, includes -32767), run of 4,
    // run of 2, run of 4. 15 clipped samples, 3 runs.
    left[5] = 32_767;
    left[6] = 32_767;
    left[8] = 32_736;
    left[9] = 32_767;
    left[10] = -32_767;
    left[12] = 32_767;
    left[13] = 32_767;
    left[14] = 32_767;
    left[15] = 32_767;
    left[20] = 32_735; // below the 0.999 threshold
    left[21] = 32_767;
    left[22] = 32_767;
    left[24] = -32_767;
    left[25] = -32_767;
    left[26] = -32_767;
    left[27] = -32_767;

    // Right: run of 3, run of 5, and one isolated boundary sample. 9 samples,
    // 2 runs.
    right[5] = 32_767;
    right[6] = 32_767;
    right[7] = 32_767;
    right[10] = 32_767;
    right[11] = 32_767;
    right[12] = 32_767;
    right[13] = 32_767;
    right[14] = 32_767;
    right[20] = 32_735;
    right[21] = 32_736;
    right[22] = 32_735;

    let interleaved: Vec<i16> = (0..FRAMES)
        .flat_map(|frame| [left[frame], right[frame]])
        .collect();
    write_pcm16(&path, 44_100, 2, &interleaved);

    let analysis = analyzer().analyze_track(&path).expect("analyze clipping");
    assert_eq!(analysis.status, FidelityStatus::Ready);
    let f = &analysis.facts;
    assert_eq!(f.channels, 2);
    assert_eq!(f.decoded_frames, FRAMES as u64);
    assert_eq!(
        f.clipped_samples, 24,
        "2 + 3 + 4 + 2 + 4 on the left, 3 + 5 + 1 on the right"
    );
    assert_eq!(f.clipped_runs, 5, "runs of at least three per channel");
}

fn write_effective_depth_24(path: &Path, samples: &[i32]) {
    write_pcm24(path, 44_100, 1, samples);
}

#[test]
fn test_effective_bit_depth_reads_left_shifted_16_and_24_with_low_bit_noise() {
    let dir = tempfile::tempdir().unwrap();
    let base = sine_i16(44_100, 1, 0.25, 1_000.0, 0.5);
    // Guarantee one odd 16-bit sample so the shifted OR ends in exactly eight zeros.
    let mut sixteen = base.clone();
    sixteen[123] = 1;

    let shifted: Vec<i32> = sixteen.iter().map(|&s| i32::from(s) << 8).collect();
    let path16 = dir.path().join("shifted_16_in_24.wav");
    write_effective_depth_24(&path16, &shifted);
    let analysis16 = analyzer().analyze_track(&path16).expect("analyze 16-in-24");
    assert_eq!(analysis16.facts.bit_depth, Some(24));
    assert_eq!(
        analysis16.facts.effective_bit_depth,
        Some(16),
        "16-bit data left-shifted into a 24-bit container reads as 16 effective bits"
    );

    let noisy: Vec<i32> = shifted
        .iter()
        .enumerate()
        .map(|(index, &sample)| sample + i32::from(index % 2 == 0))
        .collect();
    let path24 = dir.path().join("noisy_24.wav");
    write_effective_depth_24(&path24, &noisy);
    let analysis24 = analyzer().analyze_track(&path24).expect("analyze noisy 24");
    assert_eq!(analysis24.facts.bit_depth, Some(24));
    assert_eq!(
        analysis24.facts.effective_bit_depth,
        Some(24),
        "low-bit noise at the 24-bit LSB makes all 24 bits effective"
    );
}

#[test]
fn test_lossy_codec_has_zero_clipping_no_effective_depth_and_not_applicable_integrity() {
    let path = fixture_audio("main_mp3_128.mp3");
    let analysis = analyzer()
        .analyze_track(&path)
        .expect("analyze MP3 fixture");
    assert_eq!(analysis.status, FidelityStatus::Ready);
    let f = &analysis.facts;
    assert_eq!(f.codec, AudioCodec::Mp3);
    assert!(!f.codec.is_lossless());
    assert_eq!(f.clipped_samples, 0, "lossy codecs store zero clipping");
    assert_eq!(f.clipped_runs, 0, "lossy codecs store zero clipping");
    assert_eq!(
        f.effective_bit_depth, None,
        "lossy codecs do not report effective depth"
    );
    assert_eq!(f.bit_depth, None);
    assert_eq!(f.integrity, IntegrityOutcome::NotApplicable);
    assert!(f.decoded_frames > 0);
    assert!(
        f.expected_frames.is_some(),
        "MP3 fixture carries a declared frame count"
    );
    let bitrate = f
        .bitrate_bps
        .expect("declared duration yields an average bitrate");
    assert!(
        (110_000..=145_000).contains(&bitrate),
        "a 128 kbps MP3 should average about 128000 bps, got {bitrate}"
    );
}

#[test]
fn test_flac_integrity_reports_verified_mismatch_and_no_checksum() {
    let verified_path = fixture_audio("too_short.flac");
    let verified = analyzer()
        .analyze_track(&verified_path)
        .expect("analyze FLAC fixture");
    assert_eq!(verified.status, FidelityStatus::Ready);
    let f = &verified.facts;
    assert_eq!(f.codec, AudioCodec::Flac);
    assert_eq!(f.sample_rate, 44_100);
    assert_eq!(f.channels, 2);
    assert_eq!(f.bit_depth, Some(16));
    assert_eq!(f.integrity, IntegrityOutcome::Verified);
    assert_eq!(f.expected_frames, Some(35_280));
    assert_eq!(f.decoded_frames, 35_280);
    assert_eq!(
        f.loudness_range_lu, None,
        "a 0.8 s track is too short for an LRA"
    );
    assert_eq!(
        f.bitrate_bps, None,
        "lossless codecs have no average bitrate fact"
    );

    let original = std::fs::read(&verified_path).expect("read FLAC fixture");
    assert_eq!(
        &original[4..8],
        &[0x00, 0x00, 0x00, 0x22],
        "the first FLAC metadata block is a 34-byte STREAMINFO"
    );
    let dir = tempfile::tempdir().unwrap();

    let mut mismatched = original.clone();
    mismatched[26] ^= 0x01;
    let mismatch_path = dir.path().join("mismatch.flac");
    std::fs::write(&mismatch_path, &mismatched).unwrap();
    let mismatch = analyzer()
        .analyze_track(&mismatch_path)
        .expect("a flip in the stored MD5 still decodes");
    assert_eq!(mismatch.status, FidelityStatus::Ready);
    assert_eq!(mismatch.facts.integrity, IntegrityOutcome::Mismatch);

    let mut no_checksum = original.clone();
    no_checksum[26..42].fill(0);
    let no_checksum_path = dir.path().join("no_checksum.flac");
    std::fs::write(&no_checksum_path, &no_checksum).unwrap();
    let no_checksum = analyzer()
        .analyze_track(&no_checksum_path)
        .expect("a zeroed MD5 is valid FLAC");
    assert_eq!(no_checksum.status, FidelityStatus::Ready);
    assert_eq!(no_checksum.facts.integrity, IntegrityOutcome::NoChecksum);
}

#[test]
fn test_corrupt_and_unsupported_files_return_typed_fidelity_errors() {
    let analyzer = analyzer();

    let corrupt = fixture_audio("corrupt.mp3");
    let corrupt_err = analyzer
        .analyze_track(&corrupt)
        .expect_err("the corrupt fixture must fail");
    assert_fidelity_error(&corrupt_err, &corrupt);

    let dir = tempfile::tempdir().unwrap();
    let unsupported = dir.path().join("not_audio.wav");
    std::fs::write(&unsupported, b"this is not a RIFF wave file").unwrap();
    let unsupported_err = analyzer
        .analyze_track(&unsupported)
        .expect_err("an unsupported file must fail");
    assert_fidelity_error(&unsupported_err, &unsupported);

    let missing = dir.path().join("missing.flac");
    let missing_err = analyzer
        .analyze_track(&missing)
        .expect_err("a missing file must fail");
    assert_fidelity_error(&missing_err, &missing);
}

/// Second-order section used to shape the band-limited test noise.
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn lowpass(cos_w0: f64, sin_w0: f64, q: f64) -> Self {
        let alpha = sin_w0 / (2.0 * q);
        let a0 = 1.0 + alpha;
        let b0 = (1.0 - cos_w0) * 0.5 / a0;
        let b1 = (1.0 - cos_w0) / a0;
        let b2 = b0;
        let a1 = -2.0 * cos_w0 / a0;
        let a2 = (1.0 - alpha) / a0;
        Self {
            b0,
            b1,
            b2,
            a1,
            a2,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// Deterministic 8th-order Butterworth low-pass noise (1 kHz cutoff) scaled to
/// a 0.5 peak. Its spectral edge gives predictable bandwidth (~2.37 kHz at
/// -60 dB) and steepness (~48 dB/octave) at every sample rate.
fn band_limited_noise(sample_rate: u32, seconds: f64) -> Vec<f32> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let frames = (seconds * f64::from(sample_rate)).round() as usize;
    let mut state: u32 = 0x1234_5678;
    let mut signal = Vec::with_capacity(frames);
    for _ in 0..frames {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let unit = f64::from(state) / f64::from(u32::MAX);
        signal.push(2.0 * unit - 1.0);
    }

    let cutoff = 1_000.0_f64;
    let w0 = 2.0 * PI * cutoff / f64::from(sample_rate);
    let cos_w0 = w0.cos();
    let sin_w0 = w0.sin();
    let mut stages: Vec<Biquad> = [0.509_795_58, 0.601_344_89, 0.899_976_22, 2.562_915_45]
        .into_iter()
        .map(|q| Biquad::lowpass(cos_w0, sin_w0, q))
        .collect();
    for sample in &mut signal {
        *sample = stages
            .iter_mut()
            .fold(*sample, |acc, stage| stage.process(acc));
    }

    let peak = signal
        .iter()
        .fold(0.0_f64, |max, &value| max.max(value.abs()));
    if peak > 0.0 {
        for sample in &mut signal {
            *sample *= 0.5 / peak;
        }
    }
    signal
        .into_iter()
        .map(|value| {
            #[allow(clippy::cast_possible_truncation)]
            let sample = value as f32;
            sample
        })
        .collect()
}

/// A mono 0.5-amplitude 1 kHz sine at `sample_rate`: known loudness
/// (-3.0103 LUFS at full scale plus 20*log10(0.5)) and known peaks. Returns
/// (loudness, true peak, sample peak) in dB.
fn assert_rate_sweep_sine(
    analyzer: &SymphoniaFidelityAnalyzer,
    dir: &Path,
    sample_rate: u32,
) -> (f64, f64, f64) {
    let expected_peak = 20.0 * 0.5_f64.log10();
    let expected_loudness = -3.0103 + expected_peak;
    let path = dir.join(format!("sine_{sample_rate}.wav"));
    let sine = sine_i16(sample_rate, 1, 3.0, 1_000.0, 0.5);
    write_pcm16(&path, sample_rate, 1, &sine);

    let analysis = analyzer
        .analyze_track(&path)
        .expect("analyze rate-sweep sine");
    assert_eq!(analysis.status, FidelityStatus::Ready);
    let f = &analysis.facts;
    let loudness = f.loudness_lufs.expect("sine loudness");
    let true_peak = f.true_peak_dbtp.expect("sine true peak");
    let sample_peak = f.sample_peak_dbfs.expect("sine sample peak");
    let plr = f.plr_lu.expect("sine PLR");
    assert_eq!(f.clipped_samples, 0, "sr {sample_rate}: sine never clips");
    assert!(
        (loudness - expected_loudness).abs() < 0.15,
        "sr {sample_rate}: sine loudness {loudness} vs expected {expected_loudness} LUFS"
    );
    assert!(
        (sample_peak - expected_peak).abs() < 0.02,
        "sr {sample_rate}: sine sample peak {sample_peak} vs expected {expected_peak} dBFS"
    );
    assert!(
        (true_peak - expected_peak).abs() < 0.15,
        "sr {sample_rate}: sine true peak {true_peak} vs expected {expected_peak} dBTP"
    );
    assert!(
        (plr - (true_peak - loudness)).abs() < 1e-9,
        "sr {sample_rate}: PLR is true peak minus integrated loudness"
    );
    (loudness, true_peak, sample_peak)
}

/// The sample-rate sweep: the same band-limited noise and a known 1 kHz sine
/// at 44.1, 48, 88.2, 96 and 192 kHz. The preset noise pins the spectral facts
/// (bandwidth, edge steepness, dead-zone share); the sine pins integrated
/// loudness, true peak, sample peak, and PLR, all of which must agree across
/// rates.
#[test]
fn test_band_limited_signals_agree_across_sample_rates() {
    // 8th-order Butterworth at 1 kHz: -60 dB at fc * 10^(60/(20*8)) = 2371 Hz,
    // and 40 dB of falloff over log2(10^(4/16)) octaves is 48.16 dB/octave.
    let expected_bandwidth = 1_000.0 * 10f64.powf(6.0 / 16.0);
    let expected_edge = 40.0 / (10f64.powf(4.0 / 16.0)).log2();
    let analyzer = analyzer();

    let mut bandwidths = Vec::new();
    let mut edges = Vec::new();
    let mut dead_zones = Vec::new();
    let mut loudnesses = Vec::new();
    let mut true_peaks = Vec::new();
    let mut sample_peaks = Vec::new();
    for sample_rate in [44_100u32, 48_000, 88_200, 96_000, 192_000] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("band_limited_{sample_rate}.wav"));
        let samples = band_limited_noise(sample_rate, 4.0);
        write_wav_f32(&path, sample_rate, 1, &samples);

        let analysis = analyzer
            .analyze_track(&path)
            .expect("analyze band-limited signal");
        assert_eq!(analysis.status, FidelityStatus::Ready);
        let f = &analysis.facts;
        assert_eq!(f.sample_rate, sample_rate);

        let bandwidth = f.bandwidth_hz.expect("bandwidth");
        let edge = f.edge_db_per_octave.expect("edge steepness");
        let dead_zone = f.dead_zone_share.expect("dead-zone share");
        assert!(
            (bandwidth / expected_bandwidth - 1.0).abs() < 0.12,
            "sr {sample_rate}: bandwidth {bandwidth} vs expected {expected_bandwidth}"
        );
        assert!(
            (edge / expected_edge - 1.0).abs() < 0.25,
            "sr {sample_rate}: edge steepness {edge} vs expected {expected_edge}"
        );
        assert!(
            dead_zone > 0.95,
            "sr {sample_rate}: an 8th-order low-pass has a quiet dead zone, got {dead_zone}"
        );
        bandwidths.push(bandwidth);
        edges.push(edge);
        dead_zones.push(dead_zone);

        let (loudness, true_peak, sample_peak) =
            assert_rate_sweep_sine(&analyzer, dir.path(), sample_rate);
        loudnesses.push(loudness);
        true_peaks.push(true_peak);
        sample_peaks.push(sample_peak);
    }

    let spread = |values: &[f64]| {
        let min = values.iter().copied().fold(f64::INFINITY, f64::min);
        let max = values.iter().copied().fold(0.0_f64, f64::max);
        max / min - 1.0
    };
    assert!(
        spread(&bandwidths) < 0.15,
        "bandwidths must agree across sample rates: {bandwidths:?}"
    );
    assert!(
        spread(&edges) < 0.25,
        "edge steepness must agree across sample rates: {edges:?}"
    );
    let dz_min = dead_zones.iter().copied().fold(f64::INFINITY, f64::min);
    let dz_max = dead_zones.iter().copied().fold(0.0_f64, f64::max);
    assert!(
        dz_max - dz_min < 0.05,
        "dead-zone shares must agree across sample rates: {dead_zones:?}"
    );

    // The sine's loudness and peaks must agree across rates as well (dB
    // values are already logarithmic, so the spread is max - min).
    let db_spread = |values: &[f64]| {
        let min = values.iter().copied().fold(f64::INFINITY, f64::min);
        let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        max - min
    };
    assert!(
        db_spread(&loudnesses) < 0.1,
        "integrated loudness must agree across sample rates: {loudnesses:?}"
    );
    assert!(
        db_spread(&true_peaks) < 0.1,
        "true peaks must agree across sample rates: {true_peaks:?}"
    );
    assert!(
        db_spread(&sample_peaks) < 0.02,
        "sample peaks must agree across sample rates: {sample_peaks:?}"
    );
}

/// Mono 1 kHz sines below full scale: integrated loudness and both peaks
/// scale with 20*log10(amplitude), anchored at the full-scale case the
/// `test_full_scale_sine_measures_expected_loudness_and_peaks` test pins
/// (-3.01 LUFS, 0 dBFS, 0 dBTP). The intersample case where true peak exceeds
/// sample peak and 0 dBTP is pinned by the existing fs/4 tests above.
#[test]
fn test_sine_amplitude_sweep_scales_loudness_true_peak_and_sample_peak() {
    let dir = tempfile::tempdir().unwrap();
    let analyzer = analyzer();
    for amplitude in [0.5_f64, 0.25, 0.125, 0.0625] {
        let path = dir.path().join(format!("sine_{amplitude}.wav"));
        let samples = sine_i16(44_100, 1, 3.0, 1_000.0, amplitude);
        write_pcm16(&path, 44_100, 1, &samples);

        let analysis = analyzer.analyze_track(&path).expect("analyze sine");
        assert_eq!(analysis.status, FidelityStatus::Ready);
        let f = &analysis.facts;
        let offset_db = 20.0 * amplitude.log10();
        let expected_loudness = -3.0103 + offset_db;
        let loudness = f.loudness_lufs.expect("integrated loudness");
        assert!(
            (loudness - expected_loudness).abs() < 0.1,
            "amplitude {amplitude}: loudness {loudness} vs expected {expected_loudness} LUFS"
        );
        let sample_peak = f.sample_peak_dbfs.expect("sample peak");
        assert!(
            (sample_peak - offset_db).abs() < 0.02,
            "amplitude {amplitude}: sample peak {sample_peak} vs expected {offset_db} dBFS"
        );
        let true_peak = f.true_peak_dbtp.expect("true peak");
        assert!(
            (true_peak - offset_db).abs() < 0.15,
            "amplitude {amplitude}: true peak {true_peak} vs expected {offset_db} dBTP"
        );
        assert_eq!(
            f.clipped_samples, 0,
            "amplitude {amplitude} is below full scale"
        );
    }
}

/// (case name, 48 kHz stereo `(seconds, level_dbfs)` segments, expected value).
type EbuCase = (&'static str, &'static [(f64, f64)], f64);

/// Write concatenated `(seconds, level_dbfs)` EBU Tech 3341/3342 stereo
/// segments (in-phase 1 kHz sines, per-channel peak levels in dBFS) as one
/// 48 kHz 16-bit PCM WAV under the temporary directory.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn write_ebu_segments(path: &Path, segments: &[(f64, f64)]) {
    let frames: usize = segments
        .iter()
        .map(|&(seconds, _)| (seconds * 48_000.0).round() as usize)
        .sum();
    let mut samples = Vec::with_capacity(frames * 2);
    for &(seconds, level_dbfs) in segments {
        let amplitude = 10f64.powf(level_dbfs / 20.0);
        samples.extend(sine_i16(48_000, 2, seconds, 1_000.0, amplitude));
    }
    write_pcm16(path, 48_000, 2, &samples);
}

fn measure_ebu_segments(
    analyzer: &SymphoniaFidelityAnalyzer,
    dir: &Path,
    name: &str,
    segments: &[(f64, f64)],
) -> FidelityFacts {
    let path = dir.join(name);
    write_ebu_segments(&path, segments);
    let analysis = analyzer
        .analyze_track(&path)
        .unwrap_or_else(|error| panic!("{name}: analyze failed: {error}"));
    assert_eq!(analysis.status, FidelityStatus::Ready, "{name}");
    assert_eq!(analysis.facts.sample_rate, 48_000, "{name}");
    assert_eq!(analysis.facts.channels, 2, "{name}");
    analysis.facts
}

/// EBU Tech 3341 Table 1 cases 1, 2, and 5: the calibration levels and the
/// ungated energy-weighted mix. Case 1 is 20 s at -23 dBFS -> -23.0 ±0.1
/// LUFS; case 2 is 20 s at -33 dBFS -> -33.0 ±0.1 LUFS; case 5 is 20 s at
/// -26, 20.1 s at -20, 20 s at -26 -> -23.0 ±0.1 LUFS.
#[test]
fn test_ebu_tech_3341_integrated_loudness_matches_stated_tolerances() {
    let dir = tempfile::tempdir().unwrap();
    let analyzer = analyzer();
    let cases: [EbuCase; 3] = [
        ("case_1.wav", &[(20.0, -23.0)], -23.0),
        ("case_2.wav", &[(20.0, -33.0)], -33.0),
        (
            "case_5.wav",
            &[(20.0, -26.0), (20.1, -20.0), (20.0, -26.0)],
            -23.0,
        ),
    ];
    for (name, segments, expected) in cases {
        let facts = measure_ebu_segments(&analyzer, dir.path(), name, segments);
        let loudness = facts.loudness_lufs.expect("integrated loudness");
        assert!(
            (loudness - expected).abs() <= 0.1,
            "EBU Tech 3341 {name}: I = {loudness} LUFS, expected {expected} ±0.1 LUFS"
        );
    }
}

/// EBU Tech 3341 Table 1 cases 3 and 4: the relative gate (-10 LU) and the
/// absolute gate (-70 LUFS). Case 3 is 10 s at -36, 60 s at -23, 10 s at -36
/// -> -23.0 ±0.1 LUFS; case 4 adds 10 s at -72 at both ends -> -23.0 ±0.1
/// LUFS. In both cases the quiet segments must not move integrated loudness.
#[test]
fn test_ebu_tech_3341_absolute_and_relative_gates_exclude_quiet_segments() {
    let dir = tempfile::tempdir().unwrap();
    let analyzer = analyzer();
    let cases: [(&str, &[(f64, f64)]); 2] = [
        ("case_3.wav", &[(10.0, -36.0), (60.0, -23.0), (10.0, -36.0)]),
        (
            "case_4.wav",
            &[
                (10.0, -72.0),
                (10.0, -36.0),
                (60.0, -23.0),
                (10.0, -36.0),
                (10.0, -72.0),
            ],
        ),
    ];
    for (name, segments) in cases {
        let facts = measure_ebu_segments(&analyzer, dir.path(), name, segments);
        let loudness = facts.loudness_lufs.expect("integrated loudness");
        assert!(
            (loudness - (-23.0)).abs() <= 0.1,
            "EBU Tech 3341 {name}: gated I = {loudness} LUFS, expected -23.0 ±0.1 LUFS"
        );
    }
}

/// EBU Tech 3342 Table 1 cases 1-4: 20 s stereo tone segments whose level
/// steps give LRA 10, 5, 20, and 15 LU (±1 LU). The authentic-programme cases
/// 5 and 6 cannot be synthesized and are not redistributed.
#[test]
fn test_ebu_tech_3342_loudness_range_matches_stated_tolerances() {
    let dir = tempfile::tempdir().unwrap();
    let analyzer = analyzer();
    let cases: [EbuCase; 4] = [
        ("case_1.wav", &[(20.0, -20.0), (20.0, -30.0)], 10.0),
        ("case_2.wav", &[(20.0, -20.0), (20.0, -15.0)], 5.0),
        ("case_3.wav", &[(20.0, -40.0), (20.0, -20.0)], 20.0),
        (
            "case_4.wav",
            &[
                (20.0, -50.0),
                (20.0, -35.0),
                (20.0, -20.0),
                (20.0, -35.0),
                (20.0, -50.0),
            ],
            15.0,
        ),
    ];
    for (name, segments, expected) in cases {
        let facts = measure_ebu_segments(&analyzer, dir.path(), name, segments);
        let lra = facts.loudness_range_lu.expect("loudness range");
        assert!(
            (lra - expected).abs() <= 1.0,
            "EBU Tech 3342 {name}: LRA = {lra} LU, expected {expected} ±1 LU"
        );
    }
}
