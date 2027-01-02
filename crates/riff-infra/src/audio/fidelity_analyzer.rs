//! Fidelity analyzer adapter: decode one Track once through symphonia and
//! measure every Fidelity Passport fact.
//!
//! The analyzer owns its decode path (it needs codec parameters such as bit
//! depth and the FLAC verification check before decoding, which the playback
//! decoder does not expose). One decode feeds every measurement:
//!
//! - `ebur128` configured for BS.1770-4 integrated loudness, Annex 2 true peak
//!   (`Mode::TRUE_PEAK`), sample peak, and EBU Tech 3342 loudness range;
//! - clipping runs and the integer effective-bit-depth OR, both only for
//!   lossless codecs;
//! - a streamed Hann-windowed 4096-point `realfft` STFT with a 2048-sample hop
//!   for bandwidth, edge steepness, and dead-zone share.
//!
//! The forward FFT is planned once per analyzer instance and reused for every
//! frame. Decoding uses bounded per-packet scratch and fixed-size measurement
//! buffers; no buffer is sized to the whole Track. The analyzer never writes a
//! file, never reads tags, and never touches the Application Store.

use ebur128::{EbuR128, Mode};
use realfft::num_complex::Complex;
use realfft::{FftError, RealFftPlanner, RealToComplex};
use riff_library::app::errors::LibraryError;
use riff_library::infra::ports::{FidelityAnalyzer, TrackAnalysis};
use riff_persistence::fidelity::{
    AudioCodec, FidelityFacts, FidelityStatus, IntegrityOutcome, ResampleFingerprint,
};
use std::path::Path;
use std::sync::Arc;
use symphonia::core::audio::sample::{i24, u24};
use symphonia::core::audio::{Audio, Channels, GenericAudioBufferRef, GenericAudioSlice};
use symphonia::core::codecs::audio::well_known::{
    CODEC_ID_AAC, CODEC_ID_ALAC, CODEC_ID_FLAC, CODEC_ID_MONKEYS_AUDIO, CODEC_ID_MP1, CODEC_ID_MP2,
    CODEC_ID_MP3, CODEC_ID_OPUS, CODEC_ID_PCM_MULAW, CODEC_ID_PCM_S32LE, CODEC_ID_RALF,
    CODEC_ID_TRUEHD, CODEC_ID_TTA, CODEC_ID_VORBIS, CODEC_ID_WAVPACK,
};
use symphonia::core::codecs::audio::{
    AudioCodecId, AudioDecoder, AudioDecoderOptions, FinalizeResult,
};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::formats::FormatReader;

use super::decoder::{OpenStreamError, OpenStreamOptions, open_stream};

/// Samples per STFT analysis frame.
pub const STFT_FRAME_SIZE: usize = 4096;
/// Samples advanced between consecutive STFT frames.
pub const STFT_HOP_SIZE: usize = 2048;
/// Bins in the real-to-complex half spectrum of one STFT frame (0..=2048).
pub const STFT_HALF_SPECTRUM_BINS: usize = STFT_FRAME_SIZE / 2 + 1;

/// Frames whose RMS is below this level are not measured by the STFT.
pub(crate) const RMS_FLOOR_DBFS: f64 = -90.0;
/// Bandwidth is the highest bin within this many dB of the averaged peak.
const BANDWIDTH_DROP_DB: f64 = 60.0;
/// Edge steepness measures the fall from this relative level...
const EDGE_NEAR_DROP_DB: f64 = -20.0;
/// ...to this one.
const EDGE_FAR_DROP_DB: f64 = -60.0;
/// A dead-zone frame passes when its strongest bin above the floor is at
/// least this many dB below the frame peak.
const DEAD_ZONE_DROP_DB: f64 = 75.0;
/// Peak-relative cutoff: the highest bin whose averaged power is within this
/// many dB of the averaged spectrum peak.
const CUTOFF_DROP_DB: f64 = 65.0;
/// Width of one cutoff-stability bucket in Hz.
const STABILITY_BUCKET_HZ: f64 = 500.0;
/// Spectral-hole analysis window in Hz.
const HOLE_WINDOW_LOW_HZ: f64 = 4_000.0;
const HOLE_WINDOW_HIGH_HZ: f64 = 16_000.0;
/// A 0.5 kHz sub-band in 4–16 kHz is a hole when its averaged power is this
/// many dB below the local envelope (the median of its neighbours' power).
const HOLE_DROP_DB: f64 = 30.0;
/// The resampling fingerprint accepts a cutoff within this fraction of the
/// sample rate of 1/2 or 1/4 of the sample rate.
const RESAMPLE_FINGERPRINT_TOLERANCE: f64 = 0.01;
/// Clipping counts samples at or above this full-scale magnitude.
const CLIP_THRESHOLD: f32 = 0.999;
/// Consecutive clipped samples within one channel that make one run.
const CLIP_RUN_MIN: u32 = 3;
/// LRA needs at least two 3 s short-term blocks sampled on the 1 s step, so
/// the first meaningful value is available at 4 s.
const LRA_MIN_SECONDS: u64 = 4;

/// A planned real-to-complex forward transform for the analyzer's STFT frame.
///
/// Constructing it plans the FFT once; the analyzer reuses the same plan for
/// every frame and every Track. The caller applies the Hann window before
/// calling [`StftForward::transform`].
pub struct StftForward {
    pub(crate) plan: Arc<dyn RealToComplex<f64>>,
}

impl StftForward {
    /// Plan the 4096-point forward real FFT once.
    #[must_use]
    pub fn new() -> Self {
        let mut planner = RealFftPlanner::<f64>::new();
        Self {
            plan: planner.plan_fft_forward(STFT_FRAME_SIZE),
        }
    }

    /// Number of complex bins in the half spectrum (2049).
    #[must_use]
    pub fn bins(&self) -> usize {
        self.plan.complex_len()
    }

    /// Minimum reusable scratch length for [`StftForward::transform`].
    #[must_use]
    pub fn scratch_len(&self) -> usize {
        self.plan.get_scratch_len()
    }

    /// Transform one 4096-sample real frame into its 2049-bin half spectrum.
    ///
    /// `input` is used as FFT scratch space and its contents are garbage
    /// afterwards.
    pub fn transform(
        &self,
        input: &mut [f64],
        output: &mut [Complex<f64>],
        scratch: &mut [Complex<f64>],
    ) -> Result<(), FftError> {
        self.plan.process_with_scratch(input, output, scratch)
    }
}

impl Default for StftForward {
    fn default() -> Self {
        Self::new()
    }
}

/// The Fidelity analyzer: owns the STFT plan, decodes each Track once, and
/// measures every fact.
pub struct SymphoniaFidelityAnalyzer {
    stft: StftForward,
}

impl SymphoniaFidelityAnalyzer {
    /// Build an analyzer and plan its 4096-point forward FFT once.
    #[must_use]
    pub fn new() -> Self {
        Self {
            stft: StftForward::new(),
        }
    }
}

impl Default for SymphoniaFidelityAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl FidelityAnalyzer for SymphoniaFidelityAnalyzer {
    fn analyze_track(&self, path: &Path) -> Result<TrackAnalysis, LibraryError> {
        analyze_track_inner(&self.stft, path)
    }
}

/// One non-silent track's STFT-derived facts.
struct StftMetrics {
    bandwidth_hz: Option<f64>,
    edge_db_per_octave: Option<f64>,
    dead_zone_share: Option<f64>,
    cutoff_hz: Option<f64>,
    cutoff_stability_share: Option<f64>,
    cutoff_spread_khz: Option<f64>,
    spectral_hole_density: Option<f64>,
    resample_fingerprint: Option<ResampleFingerprint>,
}

/// Streamed Hann-windowed STFT estimator with fixed-size buffers.
struct StftAccumulator<'a> {
    forward: &'a StftForward,
    sample_rate: u32,
    channels: usize,
    window: Vec<f64>,
    /// The trailing samples (at most one 4096-sample frame) per channel.
    pending: Vec<Vec<f64>>,
    windowed: Vec<f64>,
    spectrum: Vec<Complex<f64>>,
    scratch: Vec<Complex<f64>>,
    /// Sum over analyzed frames of each frame-normalized bin power.
    avg_power: Vec<f64>,
    /// For each analyzed frame, the highest bin above -75 dB of that frame's
    /// peak. A fixed histogram keeps the dead-zone share exact and bounded
    /// without storing a per-frame spectrum or track-sized buffer.
    hot_histogram: Vec<u64>,
    frame_count: u64,
}

impl<'a> StftAccumulator<'a> {
    #[allow(clippy::cast_precision_loss)]
    fn new(forward: &'a StftForward, channels: usize, sample_rate: u32) -> Self {
        let window = hann_window();
        Self {
            forward,
            sample_rate,
            channels,
            window,
            pending: (0..channels)
                .map(|_| Vec::with_capacity(STFT_FRAME_SIZE))
                .collect(),
            windowed: vec![0.0; STFT_FRAME_SIZE],
            spectrum: vec![Complex::new(0.0, 0.0); STFT_HALF_SPECTRUM_BINS],
            scratch: vec![Complex::new(0.0, 0.0); forward.scratch_len()],
            avg_power: vec![0.0; STFT_HALF_SPECTRUM_BINS],
            hot_histogram: vec![0; STFT_HALF_SPECTRUM_BINS],
            frame_count: 0,
        }
    }

    /// Feed one decoded interleaved chunk, framing each channel independently.
    fn feed_interleaved(&mut self, interleaved: &[f32], frames: usize) -> Result<(), String> {
        for channel in 0..self.channels {
            let mut frame = 0;
            while frame < frames {
                let room = STFT_FRAME_SIZE - self.pending[channel].len();
                let take = room.min(frames - frame);
                for offset in 0..take {
                    let index = (frame + offset) * self.channels + channel;
                    self.pending[channel].push(f64::from(interleaved[index]));
                }
                frame += take;
                if self.pending[channel].len() == STFT_FRAME_SIZE {
                    self.process_frame(channel)?;
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::cast_precision_loss)]
    fn process_frame(&mut self, channel: usize) -> Result<(), String> {
        let mut sum_sq = 0.0_f64;
        {
            let Self {
                pending,
                windowed,
                window,
                ..
            } = self;
            let frame = &pending[channel];
            for ((slot, &sample), &weight) in
                windowed.iter_mut().zip(frame.iter()).zip(window.iter())
            {
                sum_sq += sample * sample;
                *slot = sample * weight;
            }
        }
        let rms = (sum_sq / STFT_FRAME_SIZE as f64).sqrt();
        let rms_floor = 10f64.powf(RMS_FLOOR_DBFS / 20.0);
        if rms >= rms_floor {
            let forward = self.forward;
            forward
                .transform(&mut self.windowed, &mut self.spectrum, &mut self.scratch)
                .map_err(|e| format!("STFT transform failed: {e}"))?;
            self.accumulate_spectrum();
        }
        self.pending[channel].drain(..STFT_HOP_SIZE);
        Ok(())
    }

    fn accumulate_spectrum(&mut self) {
        let mut peak = 0.0_f64;
        for bin in &self.spectrum {
            let power = bin.re * bin.re + bin.im * bin.im;
            if power > peak {
                peak = power;
            }
        }
        if peak <= 0.0 || !peak.is_finite() {
            return;
        }
        let hot_threshold = peak * 10f64.powf(-DEAD_ZONE_DROP_DB / 10.0);
        let mut highest_hot_bin = 0;
        for (index, bin) in self.spectrum.iter().enumerate() {
            let power = bin.re * bin.re + bin.im * bin.im;
            self.avg_power[index] += power / peak;
            if power > hot_threshold {
                highest_hot_bin = index;
            }
        }
        self.hot_histogram[highest_hot_bin] += 1;
        self.frame_count += 1;
    }

    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn finish(&self) -> StftMetrics {
        let empty = StftMetrics {
            bandwidth_hz: None,
            edge_db_per_octave: None,
            dead_zone_share: None,
            cutoff_hz: None,
            cutoff_stability_share: None,
            cutoff_spread_khz: None,
            spectral_hole_density: None,
            resample_fingerprint: None,
        };
        if self.frame_count == 0 {
            return empty;
        }
        let peak = self.avg_power.iter().copied().fold(0.0_f64, f64::max);
        if peak <= 0.0 || !peak.is_finite() {
            return empty;
        }
        let bin_hz = f64::from(self.sample_rate) / STFT_FRAME_SIZE as f64;
        let bandwidth_threshold = peak * 10f64.powf(-BANDWIDTH_DROP_DB / 10.0);
        let bandwidth_bin = self
            .avg_power
            .iter()
            .rposition(|&power| power >= bandwidth_threshold)
            .unwrap_or(0);
        let bandwidth_hz = bandwidth_bin as f64 * bin_hz;

        let edge = {
            let near_threshold = peak * 10f64.powf(EDGE_NEAR_DROP_DB / 10.0);
            let far_threshold = peak * 10f64.powf(EDGE_FAR_DROP_DB / 10.0);
            let near_bin = (1..STFT_HALF_SPECTRUM_BINS)
                .rev()
                .find(|&bin| self.avg_power[bin] >= near_threshold);
            near_bin.and_then(|near| {
                let far = (near + 1..STFT_HALF_SPECTRUM_BINS)
                    .find(|&bin| self.avg_power[bin] <= far_threshold)?;
                let f_low = near as f64 * bin_hz;
                let f_high = far as f64 * bin_hz;
                (f_low > 0.0 && f_high > f_low).then(|| 40.0 / (f_high / f_low).log2())
            })
        };

        let nyquist = f64::from(self.sample_rate) / 2.0;
        let floor_hz = bandwidth_hz + f64::max(1_000.0, 0.1 * bandwidth_hz);
        let dead_zone_share = if floor_hz >= nyquist {
            None
        } else {
            // The first bin strictly above the floor frequency.
            let first_above_bin =
                ((floor_hz / bin_hz).floor() as usize + 1).min(STFT_HALF_SPECTRUM_BINS);
            let passing: u64 = self.hot_histogram[..first_above_bin].iter().sum();
            Some(passing as f64 / self.frame_count as f64)
        };

        let cutoff_hz = self
            .avg_power
            .iter()
            .rposition(|&power| power >= peak * 10f64.powf(-CUTOFF_DROP_DB / 10.0))
            .map(|bin| bin as f64 * bin_hz);
        let (cutoff_stability_share, cutoff_spread_khz) = self.cutoff_stability(bin_hz);
        let spectral_hole_density = self.spectral_hole_density(bin_hz);
        let resample_fingerprint =
            cutoff_hz.and_then(|cutoff| resample_fingerprint(cutoff, self.sample_rate));

        StftMetrics {
            bandwidth_hz: Some(bandwidth_hz),
            edge_db_per_octave: edge,
            dead_zone_share,
            cutoff_hz,
            cutoff_stability_share,
            cutoff_spread_khz,
            spectral_hole_density,
            resample_fingerprint,
        }
    }

    /// The cutoff stability share and spread from the per-frame highest-hot-bin
    /// histogram: the share of non-silent frames whose highest hot bin falls in
    /// the modal 0.5 kHz bucket, and the P10–P90 span in kHz of that bin across
    /// frames. Both are `None` when no frame was analyzed.
    #[allow(clippy::cast_precision_loss)]
    fn cutoff_stability(&self, bin_hz: f64) -> (Option<f64>, Option<f64>) {
        if self.frame_count == 0 {
            return (None, None);
        }
        #[allow(clippy::cast_precision_loss)]
        let frames = self.frame_count as f64;
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        let bucket_of = |bin: usize| -> usize {
            ((bin as f64 * bin_hz) / STABILITY_BUCKET_HZ).floor() as usize
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let bucket_bins = (STABILITY_BUCKET_HZ / bin_hz).ceil() as usize;
        let bucket_count = STFT_HALF_SPECTRUM_BINS.div_ceil(bucket_bins.max(1));
        let mut buckets = vec![0_u64; bucket_count.max(1)];
        for (bin, &count) in self.hot_histogram.iter().enumerate() {
            if count > 0 {
                let index = bucket_of(bin).min(buckets.len() - 1);
                buckets[index] += count;
            }
        }
        let modal = buckets.iter().copied().max().unwrap_or(0);
        #[allow(clippy::cast_precision_loss)]
        let stability_share = modal as f64 / frames;
        let target = |fraction: f64| -> u64 {
            #[allow(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss
            )]
            let rank = (fraction * self.frame_count as f64).ceil() as u64;
            rank.max(1)
        };
        let percentile_bin = |fraction: f64| -> usize {
            let mut seen = 0_u64;
            for (bin, &count) in self.hot_histogram.iter().enumerate() {
                seen = seen.saturating_add(count);
                if seen >= target(fraction) {
                    return bin;
                }
            }
            STFT_HALF_SPECTRUM_BINS.saturating_sub(1)
        };
        let p10 = percentile_bin(0.10) as f64 * bin_hz / 1000.0;
        let p90 = percentile_bin(0.90) as f64 * bin_hz / 1000.0;
        (Some(stability_share), Some((p90 - p10).max(0.0)))
    }

    /// Spectral-hole density: the share of 0.5 kHz sub-bands inside 4–16 kHz
    /// whose averaged power is at least [`HOLE_DROP_DB`] below the local
    /// envelope. The envelope of a sub-band is the median power of the four
    /// neighbours (two either side) so a narrow hole is judged against the
    /// content around it, not the global peak.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap
    )]
    fn spectral_hole_density(&self, bin_hz: f64) -> Option<f64> {
        if self.frame_count == 0 {
            return None;
        }
        let band_bins = (STABILITY_BUCKET_HZ / bin_hz).round().max(1.0) as usize;
        let first_band = (HOLE_WINDOW_LOW_HZ / STABILITY_BUCKET_HZ) as usize;
        let last_band = (HOLE_WINDOW_HIGH_HZ / STABILITY_BUCKET_HZ) as usize;
        let mut powers = Vec::with_capacity(last_band - first_band);
        for band in first_band..last_band {
            let start = band * band_bins;
            let end = (start + band_bins).min(STFT_HALF_SPECTRUM_BINS);
            if start >= end {
                continue;
            }
            powers.push(self.avg_power[start..end].iter().sum::<f64>() / (end - start) as f64);
        }
        if powers.len() < 5 {
            return None;
        }
        let drop_ratio = 10f64.powf(-HOLE_DROP_DB / 10.0);
        let mut holes = 0_usize;
        for index in 0..powers.len() {
            let mut neighbours: Vec<f64> = Vec::with_capacity(4);
            for offset in [-2_isize, -1, 1, 2] {
                let neighbour = index as isize + offset;
                if neighbour >= 0
                    && let Some(&power) = powers.get(neighbour as usize)
                {
                    neighbours.push(power);
                }
            }
            neighbours.sort_by(f64::total_cmp);
            let envelope = if neighbours.len().is_multiple_of(2) {
                let mid = neighbours.len() / 2;
                f64::midpoint(neighbours[mid - 1], neighbours[mid])
            } else {
                neighbours[neighbours.len() / 2]
            };
            if envelope > 0.0 && powers[index] <= envelope * drop_ratio {
                holes += 1;
            }
        }
        Some(holes as f64 / powers.len() as f64)
    }
}

/// The resampling fingerprint: `HalfSampleRate` when the measured cutoff sits
/// within [`RESAMPLE_FINGERPRINT_TOLERANCE`] of half the sample rate,
/// `QuarterSampleRate` when it sits within tolerance of a quarter, and `None`
/// when it matches neither. The two fractions never overlap, so the check
/// order is not observable.
fn resample_fingerprint(cutoff_hz: f64, sample_rate: u32) -> Option<ResampleFingerprint> {
    if sample_rate == 0 || !cutoff_hz.is_finite() {
        return None;
    }
    let rate = f64::from(sample_rate);
    let half = rate / 2.0;
    if (cutoff_hz - half).abs() <= RESAMPLE_FINGERPRINT_TOLERANCE * rate {
        return Some(ResampleFingerprint::HalfSampleRate);
    }
    let quarter = rate / 4.0;
    if (cutoff_hz - quarter).abs() <= RESAMPLE_FINGERPRINT_TOLERANCE * rate {
        return Some(ResampleFingerprint::QuarterSampleRate);
    }
    None
}

/// The 4096-point Hann analysis window shared by the analyzer and inspector.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn hann_window() -> Vec<f64> {
    (0..STFT_FRAME_SIZE)
        .map(|n| {
            let angle = 2.0 * std::f64::consts::PI * n as f64 / STFT_FRAME_SIZE as f64;
            0.5 - 0.5 * angle.cos()
        })
        .collect()
}

pub(crate) fn fidelity_error(path: &Path, reason: impl std::fmt::Display) -> LibraryError {
    LibraryError::Fidelity(format!("{}: {reason}", path.display()))
}

/// The codec and stream facts known before decoding the first packet.
#[derive(Debug, Clone)]
pub(crate) struct DecodeFormat {
    pub codec: AudioCodec,
    pub sample_rate: u32,
    pub channels: u16,
    pub channels_usize: usize,
    pub declared_bits: Option<u16>,
    pub had_verification_check: bool,
    pub expected_frames: Option<u64>,
    pub lossless: bool,
}

/// The settled outcome of decoding every packet once.
pub(crate) struct DecodeOutcome {
    pub decoded_frames: u64,
    pub finalize: FinalizeResult,
}

/// One opened Fidelity audio stream: the probed format reader and its
/// decoder, configured with the analyzer's decode path.
pub(crate) struct FidelityStream {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    info: DecodeFormat,
}

impl FidelityStream {
    pub(crate) fn info(&self) -> &DecodeFormat {
        &self.info
    }

    /// Decode every packet of the selected audio track once, handing each
    /// non-empty decoded chunk to `on_chunk` as interleaved `f32` samples.
    pub(crate) fn decode<F>(
        &mut self,
        path: &Path,
        mut on_chunk: F,
    ) -> Result<DecodeOutcome, LibraryError>
    where
        F: FnMut(&GenericAudioBufferRef<'_>, &[f32], usize) -> Result<(), LibraryError>,
    {
        let mut scratch: Vec<f32> = Vec::new();
        let mut decoded_frames = 0_u64;
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(e) => return Err(fidelity_error(path, format!("packet read failed: {e}"))),
            };
            if packet.track_id != self.track_id {
                continue;
            }
            let buffer = self
                .decoder
                .decode(&packet)
                .map_err(|e| fidelity_error(path, format!("decode failed: {e}")))?;
            let frames = buffer.frames();
            if frames == 0 {
                continue;
            }
            let frames_u64 = u64::try_from(frames)
                .map_err(|_| fidelity_error(path, "frame count out of range"))?;
            decoded_frames = decoded_frames.saturating_add(frames_u64);
            if buffer.spec().channels().count() != self.info.channels_usize {
                return Err(fidelity_error(
                    path,
                    "decoded channel count differs from the track layout",
                ));
            }
            scratch.clear();
            buffer.copy_to_vec_interleaved::<f32>(&mut scratch);
            on_chunk(&buffer, &scratch, frames)?;
        }
        let finalize = self.decoder.finalize();
        Ok(DecodeOutcome {
            decoded_frames,
            finalize,
        })
    }
}

/// Open one Track through the analyzer's decode path: probe the container,
/// select the audio track, and create its decoder with verification enabled.
pub(crate) fn open_fidelity_stream(path: &Path) -> Result<FidelityStream, LibraryError> {
    let mut registry = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut registry);
    registry.register_audio_decoder::<symphonia_adapter_libopus::OpusDecoder>();
    let decoder_options = AudioDecoderOptions::default().verify(true);
    let opened = open_stream(
        path,
        OpenStreamOptions {
            codec_registry: &registry,
            decoder_options,
        },
    )
    .map_err(|e| match e {
        OpenStreamError::Open(e) => fidelity_error(path, format!("open failed: {e}")),
        OpenStreamError::Probe(e) => fidelity_error(path, format!("probe failed: {e}")),
        OpenStreamError::NoAudioTrack => fidelity_error(path, "no audio track found"),
        OpenStreamError::Decoder(e) => {
            fidelity_error(path, format!("decoder creation failed: {e}"))
        }
    })?;

    let track_id = opened.track_id;
    let expected_frames = opened.num_frames;
    let format = opened.format;
    let decoder = opened.decoder;

    // The decoder may amend parameters from codec-specific headers (FLAC's
    // STREAMINFO supplies the declared bit depth and MD5 verification check).
    let params = decoder.codec_params().clone();
    let codec = map_audio_codec(params.codec, decoder.codec_info().short_name);
    let sample_rate = params
        .sample_rate
        .filter(|&rate| rate > 0)
        .ok_or_else(|| fidelity_error(path, "unknown sample rate"))?;
    let channels_usize = params
        .channels
        .as_ref()
        .map(Channels::count)
        .filter(|&count| count > 0)
        .ok_or_else(|| fidelity_error(path, "unknown channel layout"))?;
    let channels = u16::try_from(channels_usize)
        .map_err(|_| fidelity_error(path, "channel count out of range"))?;
    u32::try_from(channels_usize)
        .map_err(|_| fidelity_error(path, "channel count out of range"))?;
    let declared_bits = params
        .bits_per_sample
        .and_then(|bits| u16::try_from(bits).ok())
        .filter(|&bits| bits > 0);
    let lossless = codec.is_lossless();
    let had_verification_check = params.verification_check.is_some();

    Ok(FidelityStream {
        format,
        decoder,
        track_id,
        info: DecodeFormat {
            codec,
            sample_rate,
            channels,
            channels_usize,
            declared_bits,
            had_verification_check,
            expected_frames,
            lossless,
        },
    })
}

/// Every measurement fed by the decode callback, settled into Passport facts.
///
/// The decode path feeds this one decoded chunk at a time. The same raw
/// interleaved PCM can be fed in any chunk size (see the block-size test) and
/// must settle to the same facts: buffers are fixed-size and every accumulator
/// carries its state across chunks.
struct FidelityMeasurements<'a> {
    meter: EbuR128,
    stft: StftAccumulator<'a>,
    lossless: bool,
    channels: usize,
    declared_bits: Option<u16>,
    clipped_samples: u64,
    clipped_runs: u64,
    clip_runs: Vec<u32>,
    integer_or: u64,
    has_integer_path: bool,
}

impl<'a> FidelityMeasurements<'a> {
    fn new(stft: &'a StftForward, format: &DecodeFormat, meter: EbuR128) -> Self {
        Self {
            meter,
            stft: StftAccumulator::new(stft, format.channels_usize, format.sample_rate),
            lossless: format.lossless,
            channels: format.channels_usize,
            declared_bits: format.declared_bits,
            clipped_samples: 0,
            clipped_runs: 0,
            clip_runs: vec![0_u32; format.channels_usize],
            integer_or: 0,
            has_integer_path: false,
        }
    }

    /// Feed one decoded chunk: `samples` holds `frames * channels` interleaved
    /// `f32` samples and `buffer` is the decoder's integer buffer when the
    /// decoder produced one.
    fn feed(
        &mut self,
        buffer: Option<&GenericAudioBufferRef<'_>>,
        samples: &[f32],
        frames: usize,
    ) -> Result<(), String> {
        self.meter
            .add_frames_f32(samples)
            .map_err(|e| format!("metering failed: {e}"))?;

        if self.lossless {
            for frame in samples.chunks_exact(self.channels) {
                for (channel, &sample) in frame.iter().enumerate() {
                    if sample.abs() >= CLIP_THRESHOLD {
                        self.clipped_samples = self.clipped_samples.saturating_add(1);
                        let run = &mut self.clip_runs[channel];
                        *run = run.saturating_add(1);
                        if *run == CLIP_RUN_MIN {
                            self.clipped_runs = self.clipped_runs.saturating_add(1);
                        }
                    } else {
                        self.clip_runs[channel] = 0;
                    }
                }
            }
            if let (Some(bits), Some(buffer)) = (self.declared_bits, buffer)
                && accumulate_integer_or(buffer, bits, &mut self.integer_or)
            {
                self.has_integer_path = true;
            }
        }

        self.stft.feed_interleaved(samples, frames)
    }

    #[allow(clippy::too_many_lines)]
    fn finish(
        self,
        format: DecodeFormat,
        decoded_frames: u64,
        bitrate_bps: Option<u64>,
        integrity: IntegrityOutcome,
    ) -> Result<TrackAnalysis, String> {
        let Self {
            meter,
            stft,
            clipped_samples,
            clipped_runs,
            integer_or,
            has_integer_path,
            ..
        } = self;
        let codec = format.codec;
        let sample_rate = format.sample_rate;
        let channels = format.channels;
        let declared_bits = format.declared_bits;
        let lossless = format.lossless;
        let expected_frames = format.expected_frames;

        let mut true_peak_linear = 0.0_f64;
        let mut sample_peak_linear = 0.0_f64;
        for channel in 0..u32::from(channels) {
            let true_peak = meter
                .true_peak(channel)
                .map_err(|e| format!("true peak failed: {e}"))?;
            let sample_peak = meter
                .sample_peak(channel)
                .map_err(|e| format!("sample peak failed: {e}"))?;
            true_peak_linear = true_peak_linear.max(true_peak);
            sample_peak_linear = sample_peak_linear.max(sample_peak);
        }

        let silent = decoded_frames == 0 || sample_peak_linear <= 0.0;
        if silent {
            return Ok(TrackAnalysis {
                status: FidelityStatus::Silent,
                facts: FidelityFacts {
                    codec,
                    sample_rate,
                    channels,
                    bit_depth: declared_bits,
                    bitrate_bps,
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
                    cutoff_hz: None,
                    cutoff_stability_share: None,
                    cutoff_spread_khz: None,
                    spectral_hole_density: None,
                    resample_fingerprint: None,
                    effective_bit_depth: None,
                    expected_frames,
                    decoded_frames,
                    integrity,
                },
            });
        }

        let loudness_lufs = meter
            .loudness_global()
            .ok()
            .filter(|value| value.is_finite());
        let lra_min_frames = u64::from(sample_rate).saturating_mul(LRA_MIN_SECONDS);
        let loudness_range_lu = if decoded_frames >= lra_min_frames {
            meter
                .loudness_range()
                .ok()
                .filter(|value| value.is_finite())
        } else {
            None
        };
        let true_peak_dbtp = linear_to_db(true_peak_linear);
        let sample_peak_dbfs = linear_to_db(sample_peak_linear);
        let plr_lu = match (true_peak_dbtp, loudness_lufs) {
            (Some(true_peak), Some(loudness)) => Some(true_peak - loudness),
            _ => None,
        };
        let stft_metrics = stft.finish();
        let effective_bit_depth = if lossless && has_integer_path && integer_or != 0 {
            declared_bits.map(|bits| {
                let trailing = u16::try_from(integer_or.trailing_zeros()).unwrap_or(u16::MAX);
                bits.saturating_sub(trailing)
            })
        } else {
            None
        };

        Ok(TrackAnalysis {
            status: FidelityStatus::Ready,
            facts: FidelityFacts {
                codec,
                sample_rate,
                channels,
                bit_depth: declared_bits,
                bitrate_bps,
                loudness_lufs,
                true_peak_dbtp,
                sample_peak_dbfs,
                loudness_range_lu,
                plr_lu,
                clipped_samples,
                clipped_runs,
                bandwidth_hz: stft_metrics.bandwidth_hz,
                edge_db_per_octave: stft_metrics.edge_db_per_octave,
                dead_zone_share: stft_metrics.dead_zone_share,
                cutoff_hz: stft_metrics.cutoff_hz,
                cutoff_stability_share: stft_metrics.cutoff_stability_share,
                cutoff_spread_khz: stft_metrics.cutoff_spread_khz,
                spectral_hole_density: stft_metrics.spectral_hole_density,
                resample_fingerprint: stft_metrics.resample_fingerprint,
                effective_bit_depth,
                expected_frames,
                decoded_frames,
                integrity,
            },
        })
    }
}

fn analyze_track_inner(stft: &StftForward, path: &Path) -> Result<TrackAnalysis, LibraryError> {
    let mut stream = open_fidelity_stream(path)?;
    let format = stream.info().clone();
    let bitrate_bps = average_bitrate_bps(
        path,
        format.expected_frames,
        format.sample_rate,
        &format.codec,
    )?;

    let meter = EbuR128::new(
        u32::from(format.channels),
        format.sample_rate,
        Mode::I | Mode::LRA | Mode::TRUE_PEAK,
    )
    .map_err(|e| fidelity_error(path, format!("meter init failed: {e}")))?;
    let mut measurements = FidelityMeasurements::new(stft, &format, meter);

    let outcome = stream.decode(path, |buffer, scratch, frames| {
        measurements
            .feed(Some(buffer), scratch, frames)
            .map_err(|reason| fidelity_error(path, reason))?;
        Ok(())
    })?;
    let decoded_frames = outcome.decoded_frames;
    let integrity = integrity_outcome(
        &format.codec,
        format.had_verification_check,
        outcome.finalize,
    );
    measurements
        .finish(format, decoded_frames, bitrate_bps, integrity)
        .map_err(|reason| fidelity_error(path, reason))
}

fn linear_to_db(linear: f64) -> Option<f64> {
    (linear > 0.0 && linear.is_finite()).then(|| 20.0 * linear.log10())
}

fn integrity_outcome(
    codec: &AudioCodec,
    had_verification_check: bool,
    finalize: FinalizeResult,
) -> IntegrityOutcome {
    if !matches!(codec, AudioCodec::Flac) {
        return IntegrityOutcome::NotApplicable;
    }
    if !had_verification_check {
        return IntegrityOutcome::NoChecksum;
    }
    match finalize.verify_ok {
        Some(true) => IntegrityOutcome::Verified,
        Some(false) => IntegrityOutcome::Mismatch,
        None => IntegrityOutcome::NoChecksum,
    }
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn average_bitrate_bps(
    path: &Path,
    expected_frames: Option<u64>,
    sample_rate: u32,
    codec: &AudioCodec,
) -> Result<Option<u64>, LibraryError> {
    if codec.is_lossless() {
        return Ok(None);
    }
    let Some(frames) = expected_frames.filter(|&frames| frames > 0) else {
        return Ok(None);
    };
    let duration_secs = frames as f64 / f64::from(sample_rate);
    if duration_secs <= 0.0 {
        return Ok(None);
    }
    let len = std::fs::metadata(path)
        .map_err(|e| fidelity_error(path, format!("cannot read file size: {e}")))?
        .len();
    let bitrate = (len as f64 * 8.0 / duration_secs).round();
    Ok(Some(bitrate as u64))
}

fn map_audio_codec(codec: AudioCodecId, short_name: &str) -> AudioCodec {
    match codec {
        CODEC_ID_FLAC => AudioCodec::Flac,
        CODEC_ID_ALAC => AudioCodec::Alac,
        CODEC_ID_MP1 | CODEC_ID_MP2 | CODEC_ID_MP3 => AudioCodec::Mp3,
        CODEC_ID_AAC => AudioCodec::Aac,
        CODEC_ID_VORBIS => AudioCodec::Vorbis,
        CODEC_ID_OPUS => AudioCodec::Opus,
        _ if is_pcm_codec(codec) => AudioCodec::Pcm,
        _ => AudioCodec::Other {
            name: short_name.to_owned(),
            lossless: is_lossless_other(codec),
        },
    }
}

fn is_pcm_codec(codec: AudioCodecId) -> bool {
    // The well-known PCM ids form one contiguous range from signed 32-bit PCM
    // through the A-law and Mu-law companded PCM codecs.
    (CODEC_ID_PCM_S32LE..=CODEC_ID_PCM_MULAW).contains(&codec)
}

fn is_lossless_other(codec: AudioCodecId) -> bool {
    matches!(
        codec,
        CODEC_ID_WAVPACK | CODEC_ID_MONKEYS_AUDIO | CODEC_ID_TTA | CODEC_ID_RALF | CODEC_ID_TRUEHD
    )
}

/// OR the magnitudes of a buffer's integer samples, normalized to the
/// declared bit depth. Returns `false` when the decoder emitted floating
/// point samples (no integer path).
fn accumulate_integer_or(
    buffer: &GenericAudioBufferRef<'_>,
    declared_bits: u16,
    or: &mut u64,
) -> bool {
    macro_rules! signed_planes {
        ($planes:expr, $storage_bits:expr, $convert:expr) => {{
            let storage_bits: u16 = $storage_bits;
            let shift = u32::from(storage_bits.saturating_sub(declared_bits));
            for plane in $planes.iter_planes() {
                for &sample in plane {
                    let magnitude = $convert(sample).unsigned_abs() >> shift;
                    *or |= magnitude;
                }
            }
            true
        }};
    }
    macro_rules! unsigned_planes {
        ($planes:expr, $storage_bits:expr, $convert:expr) => {{
            let storage_bits: u16 = $storage_bits;
            let midpoint = 1_u64 << (storage_bits - 1);
            let shift = u32::from(storage_bits.saturating_sub(declared_bits));
            for plane in $planes.iter_planes() {
                for &sample in plane {
                    let magnitude = $convert(sample).abs_diff(midpoint) >> shift;
                    *or |= magnitude;
                }
            }
            true
        }};
    }

    match buffer.slice(..) {
        GenericAudioSlice::U8(planes) => {
            unsigned_planes!(planes, 8, |sample: u8| u64::from(sample))
        }
        GenericAudioSlice::U16(planes) => {
            unsigned_planes!(planes, 16, |sample: u16| u64::from(sample))
        }
        GenericAudioSlice::U24(planes) => {
            unsigned_planes!(planes, 24, |sample: u24| u64::from(sample.inner()))
        }
        GenericAudioSlice::U32(planes) => {
            unsigned_planes!(planes, 32, |sample: u32| u64::from(sample))
        }
        GenericAudioSlice::S8(planes) => {
            signed_planes!(planes, 8, |sample: i8| i64::from(sample))
        }
        GenericAudioSlice::S16(planes) => {
            signed_planes!(planes, 16, |sample: i16| i64::from(sample))
        }
        GenericAudioSlice::S24(planes) => {
            signed_planes!(planes, 24, |sample: i24| i64::from(sample.inner()))
        }
        GenericAudioSlice::S32(planes) => {
            signed_planes!(planes, 32, |sample: i32| i64::from(sample))
        }
        GenericAudioSlice::F32(_) | GenericAudioSlice::F64(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use symphonia::core::audio::{AudioBuffer, AudioSpec};
    use symphonia::core::codecs::audio::well_known::{CODEC_ID_ADPCM_MS, CODEC_ID_PCM_S16LE};

    const BLOCK_RATE: u32 = 48_000;
    const BLOCK_CHANNELS: usize = 2;
    const BLOCK_FRAMES: usize = 48_000 * 5;

    fn block_size_format() -> DecodeFormat {
        DecodeFormat {
            codec: AudioCodec::Pcm,
            sample_rate: BLOCK_RATE,
            channels: u16::try_from(BLOCK_CHANNELS).expect("block channels fit u16"),
            channels_usize: BLOCK_CHANNELS,
            declared_bits: Some(24),
            had_verification_check: false,
            expected_frames: Some(u64::try_from(BLOCK_FRAMES).expect("frames fit u64")),
            lossless: true,
        }
    }

    /// A deterministic stereo signal carrying every measurement path:
    ///
    /// - a 1 kHz tone stepping from 0.4 to 0.2 amplitude at the midpoint, so
    ///   loudness, LRA, and PLR have distinct values;
    /// - a 4 kHz tone at -26 dB in both halves (bandwidth and a finite edge);
    /// - a 6 kHz tone at about -64 dB in the second half only: above the
    ///   per-frame dead-zone threshold (-75 dB) but below the averaged
    ///   bandwidth threshold (-60 dB), so roughly half the frames hot;
    /// - a 5-sample left clipping run, a 3-sample right clipping run, and one
    ///   isolated clipped left sample;
    /// - 16-bit values placed in the top 16 bits of an S32 buffer declared as
    ///   24-bit, so the effective depth reads 16 bits.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss
    )]
    fn block_size_pcm() -> (Vec<f32>, Vec<i32>) {
        let mut left = Vec::with_capacity(BLOCK_FRAMES);
        let mut right = Vec::with_capacity(BLOCK_FRAMES);
        for frame in 0..BLOCK_FRAMES {
            let t = frame as f64 / f64::from(BLOCK_RATE);
            let first_half = frame < BLOCK_FRAMES / 2;
            let base_level = if first_half { 0.4 } else { 0.2 };
            let fourth = if first_half { 0.02 } else { 0.0 };
            let sixth = if first_half { 0.0 } else { 0.000_12 };
            let value = base_level * (2.0 * std::f64::consts::PI * 1_000.0 * t).sin()
                + fourth * (2.0 * std::f64::consts::PI * 4_000.0 * t).sin()
                + sixth * (2.0 * std::f64::consts::PI * 6_000.0 * t).sin();
            let sample = (value * 32_767.0).round().clamp(-32_768.0, 32_767.0) as i16;
            left.push(sample);
            right.push(sample);
        }
        // An odd magnitude leaves the integer OR with exactly eight trailing
        // zeros at 24-bit normalization.
        left[10] = 1;
        for sample in &mut left[50_000..50_005] {
            *sample = 32_767;
        }
        for sample in &mut right[60_000..60_003] {
            *sample = 32_767;
        }
        left[70_000] = 32_767;

        let mut f32_samples = Vec::with_capacity(BLOCK_FRAMES * BLOCK_CHANNELS);
        let mut integers = Vec::with_capacity(BLOCK_FRAMES * BLOCK_CHANNELS);
        for frame in 0..BLOCK_FRAMES {
            for sample in [left[frame], right[frame]] {
                f32_samples.push(f32::from(sample) / 32_768.0);
                integers.push(i32::from(sample) << 16);
            }
        }
        (f32_samples, integers)
    }

    fn run_block_chunks(
        stft: &StftForward,
        format: &DecodeFormat,
        f32_samples: &[f32],
        integers: &[i32],
        chunk_size: usize,
    ) -> TrackAnalysis {
        let meter = EbuR128::new(
            u32::from(format.channels),
            format.sample_rate,
            Mode::I | Mode::LRA | Mode::TRUE_PEAK,
        )
        .expect("meter init");
        let mut measurements = FidelityMeasurements::new(stft, format, meter);
        let spec = AudioSpec::new(format.sample_rate, Channels::Discrete(format.channels));
        let mut int_buffer = AudioBuffer::<i32>::new(spec, chunk_size);
        let total_frames = integers.len() / format.channels_usize;
        for chunk_start in (0..total_frames).step_by(chunk_size) {
            let frames = chunk_size.min(total_frames - chunk_start);
            let start_sample = chunk_start * format.channels_usize;
            let end_sample = start_sample + frames * format.channels_usize;
            int_buffer.clear();
            int_buffer
                .render_with(Some(frames), |frame, planes| {
                    let base = start_sample + frame * format.channels_usize;
                    for (channel, plane) in planes.iter_mut().enumerate() {
                        plane[frame] = integers[base + channel];
                    }
                    Ok(())
                })
                .expect("render integer chunk");
            let generic = GenericAudioBufferRef::S32(&int_buffer);
            measurements
                .feed(
                    Some(&generic),
                    &f32_samples[start_sample..end_sample],
                    frames,
                )
                .expect("feed chunk");
        }
        let decoded_frames = u64::try_from(total_frames).expect("frame count fits u64");
        measurements
            .finish(
                format.clone(),
                decoded_frames,
                None,
                IntegrityOutcome::NotApplicable,
            )
            .expect("finish measurement")
    }

    fn assert_fact_close(reference: Option<f64>, actual: Option<f64>, tolerance: f64, label: &str) {
        let reference = reference.unwrap_or_else(|| panic!("{label}: reference is unset"));
        let actual = actual.unwrap_or_else(|| panic!("{label}: chunked value is unset"));
        assert!(
            (reference - actual).abs() <= tolerance,
            "{label}: chunked value {actual} differs from whole-buffer {reference} by more than {tolerance}"
        );
    }

    #[test]
    fn test_measurements_are_independent_of_decoded_chunk_size() {
        let stft = StftForward::new();
        let format = block_size_format();
        let (f32_samples, integers) = block_size_pcm();

        let reference = run_block_chunks(&stft, &format, &f32_samples, &integers, BLOCK_FRAMES);
        assert_eq!(reference.status, FidelityStatus::Ready);
        let f = &reference.facts;
        assert_eq!(
            f.decoded_frames,
            u64::try_from(BLOCK_FRAMES).expect("frames fit u64")
        );
        assert!(f.loudness_lufs.is_some(), "loudness must be measured");
        assert!(f.true_peak_dbtp.is_some(), "true peak must be measured");
        assert!(f.sample_peak_dbfs.is_some(), "sample peak must be measured");
        assert!(
            f.loudness_range_lu.is_some(),
            "loudness range must be measured"
        );
        assert!(f.bandwidth_hz.is_some(), "bandwidth must be measured");
        assert!(
            f.edge_db_per_octave.is_some(),
            "edge steepness must be measured"
        );
        assert!(
            f.dead_zone_share.is_some(),
            "dead-zone share must be measured"
        );
        assert_eq!(f.clipped_samples, 9, "5 + 3 + 1 clipped samples");
        assert_eq!(f.clipped_runs, 2, "one clipping run per channel");
        assert_eq!(
            f.effective_bit_depth,
            Some(16),
            "16-bit data in a 24-bit container reads 16 effective bits"
        );
        let dead_zone = f.dead_zone_share.expect("dead-zone share");
        assert!(
            (0.3..0.7).contains(&dead_zone),
            "the second-half 6 kHz tone should put about half the frames in the dead zone, got {dead_zone}"
        );

        for chunk_size in [1_usize, 37, 1024, 4096] {
            let chunked = run_block_chunks(&stft, &format, &f32_samples, &integers, chunk_size);
            assert_eq!(chunked.status, reference.status);
            let c = &chunked.facts;
            assert_fact_close(f.loudness_lufs, c.loudness_lufs, 1e-4, "loudness");
            assert_fact_close(f.true_peak_dbtp, c.true_peak_dbtp, 1e-4, "true peak");
            assert_fact_close(f.sample_peak_dbfs, c.sample_peak_dbfs, 1e-6, "sample peak");
            assert_fact_close(f.loudness_range_lu, c.loudness_range_lu, 1e-4, "LRA");
            assert_fact_close(f.plr_lu, c.plr_lu, 1e-4, "PLR");
            assert_fact_close(f.bandwidth_hz, c.bandwidth_hz, 1e-6, "bandwidth");
            assert_fact_close(f.edge_db_per_octave, c.edge_db_per_octave, 1e-6, "edge");
            assert_fact_close(
                f.dead_zone_share,
                c.dead_zone_share,
                1e-6,
                "dead-zone share",
            );
            assert_eq!(
                c.clipped_samples, f.clipped_samples,
                "chunk {chunk_size}: clipped samples"
            );
            assert_eq!(
                c.clipped_runs, f.clipped_runs,
                "chunk {chunk_size}: clipped runs"
            );
            assert_eq!(
                c.effective_bit_depth, f.effective_bit_depth,
                "chunk {chunk_size}: effective bit depth"
            );
        }
    }

    #[test]
    fn test_codec_mapping_covers_known_ids_and_other_class() {
        assert_eq!(map_audio_codec(CODEC_ID_FLAC, "flac"), AudioCodec::Flac);
        assert_eq!(map_audio_codec(CODEC_ID_ALAC, "alac"), AudioCodec::Alac);
        assert_eq!(map_audio_codec(CODEC_ID_AAC, "aac"), AudioCodec::Aac);
        assert_eq!(map_audio_codec(CODEC_ID_MP3, "mp3"), AudioCodec::Mp3);
        assert_eq!(
            map_audio_codec(CODEC_ID_VORBIS, "vorbis"),
            AudioCodec::Vorbis
        );
        assert_eq!(map_audio_codec(CODEC_ID_OPUS, "opus"), AudioCodec::Opus);
        assert_eq!(
            map_audio_codec(CODEC_ID_PCM_S16LE, "pcm_s16le"),
            AudioCodec::Pcm
        );
        assert_eq!(
            map_audio_codec(CODEC_ID_PCM_MULAW, "pcm_mulaw"),
            AudioCodec::Pcm
        );
        assert_eq!(
            map_audio_codec(CODEC_ID_ADPCM_MS, "adpcm_ms"),
            AudioCodec::Other {
                name: "adpcm_ms".to_string(),
                lossless: false,
            }
        );
        assert_eq!(
            map_audio_codec(CODEC_ID_WAVPACK, "wavpack"),
            AudioCodec::Other {
                name: "wavpack".to_string(),
                lossless: true,
            }
        );
    }

    #[test]
    fn test_forward_plan_is_created_once_per_analyzer_instance() {
        let analyzer = SymphoniaFidelityAnalyzer::new();
        let before = Arc::as_ptr(&analyzer.stft.plan);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reuse.wav");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&36u32.to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&44_100u32.to_le_bytes());
        bytes.extend_from_slice(&(44_100u32 * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&0u32.to_le_bytes());
        std::fs::write(&path, bytes).unwrap();
        let _ = analyzer.analyze_track(&path);
        let after = Arc::as_ptr(&analyzer.stft.plan);
        assert_eq!(
            before, after,
            "the analyzer's forward plan must not be rebuilt"
        );
    }
    /// Build one mono tone at `frequency_hz`, 4 s at `sample_rate`.
    fn tone_i16(sample_rate: u32, frequency_hz: f64, amplitude: f64) -> Vec<i16> {
        let frames = sample_rate * 4;
        (0..frames)
            .map(|frame| {
                let t = f64::from(frame) / f64::from(sample_rate);
                let value = amplitude * (2.0 * std::f64::consts::PI * frequency_hz * t).sin();
                #[allow(clippy::cast_possible_truncation)]
                {
                    (value * 32_767.0).round() as i16
                }
            })
            .collect()
    }

    /// Run one signal through the analyzer's measurement path at a chosen
    /// chunk size and return its facts.
    fn measure_signal(
        stft: &StftForward,
        sample_rate: u32,
        samples: &[i16],
        chunk_size: usize,
    ) -> FidelityFacts {
        let frames = samples.len();
        let format = DecodeFormat {
            codec: AudioCodec::Pcm,
            sample_rate,
            channels: 1,
            channels_usize: 1,
            declared_bits: Some(16),
            had_verification_check: false,
            expected_frames: Some(u64::try_from(frames).expect("frames fit u64")),
            lossless: true,
        };
        let f32_samples: Vec<f32> = samples
            .iter()
            .map(|sample| f32::from(*sample) / 32_768.0)
            .collect();
        let meter = EbuR128::new(1, sample_rate, Mode::I | Mode::LRA | Mode::TRUE_PEAK)
            .expect("meter init");
        let mut measurements = FidelityMeasurements::new(stft, &format, meter);
        for chunk in f32_samples.chunks(chunk_size.max(1)) {
            measurements
                .feed(None, chunk, chunk.len())
                .expect("feed chunk");
        }
        measurements
            .finish(
                format,
                u64::try_from(frames).expect("frames fit u64"),
                None,
                IntegrityOutcome::NotApplicable,
            )
            .expect("finish measurement")
            .facts
    }

    #[test]
    fn test_cutoff_stability_and_spread_follow_the_modal_hot_bucket() {
        let stft = StftForward::new();
        let rate = 44_100;
        let samples = tone_i16(rate, 4_000.0, 0.5);
        let facts = measure_signal(&stft, rate, &samples, 1024);
        let stability = facts
            .cutoff_stability_share
            .expect("a steady tone has a stability share");
        assert!(
            stability >= 0.99,
            "a single tone puts every frame's highest hot bin in one bucket, got {stability}"
        );
        let spread = facts.cutoff_spread_khz.expect("a steady tone has a spread");
        assert!(
            spread <= 0.5,
            "one bucket spans at most 0.5 kHz, got {spread}"
        );

        // Block-size independence: the same signal fed in different chunks
        // settles to the same spectrum facts.
        for chunk in [1_usize, 37, 4096] {
            let other = measure_signal(&stft, rate, &samples, chunk);
            assert_fact_close(facts.cutoff_hz, other.cutoff_hz, 1e-6, "cutoff");
            assert_fact_close(
                facts.cutoff_stability_share,
                other.cutoff_stability_share,
                1e-6,
                "stability share",
            );
            assert_fact_close(
                facts.cutoff_spread_khz,
                other.cutoff_spread_khz,
                1e-6,
                "spread",
            );
            assert_fact_close(
                facts.spectral_hole_density,
                other.spectral_hole_density,
                1e-6,
                "hole density",
            );
            assert_eq!(facts.resample_fingerprint, other.resample_fingerprint);
        }
    }

    #[test]
    fn test_resample_fingerprint_matches_half_and_quarter_rate_cutoffs() {
        assert_eq!(
            resample_fingerprint(22_050.0, 44_100),
            Some(ResampleFingerprint::HalfSampleRate)
        );
        assert_eq!(
            resample_fingerprint(11_025.0, 44_100),
            Some(ResampleFingerprint::QuarterSampleRate)
        );
        assert_eq!(resample_fingerprint(16_900.0, 44_100), None);
        assert_eq!(resample_fingerprint(0.0, 0), None);
        assert_eq!(resample_fingerprint(f64::NAN, 44_100), None);

        let stft = StftForward::new();
        let samples = tone_i16(44_100, 11_025.0, 0.5);
        let facts = measure_signal(&stft, 44_100, &samples, 1024);
        assert_eq!(
            facts.resample_fingerprint,
            Some(ResampleFingerprint::QuarterSampleRate),
            "a tone at a quarter of the sample rate fingerprints as such"
        );
    }

    #[test]
    fn test_spectral_hole_density_counts_sub_bands_below_the_local_envelope() {
        let stft = StftForward::new();
        let rate = 44_100;
        let dense = tone_i16(rate, 4_000.0, 0.5);
        let dense_facts = measure_signal(&stft, rate, &dense, 1024);
        let dense_density = dense_facts
            .spectral_hole_density
            .expect("a tone has a defined hole density");
        assert!(
            dense_density <= 0.1,
            "a smooth tone creates no holes, got {dense_density}"
        );

        // A 4–16 kHz signal with a deep notch at 8 kHz: the notch sub-band
        // falls far below the local envelope, so the density rises.
        let frames = rate * 4;
        let notched: Vec<i16> = (0..frames)
            .map(|frame| {
                let t = f64::from(frame) / f64::from(rate);
                let two_pi = 2.0 * std::f64::consts::PI;
                let value = 0.3 * (two_pi * 6_000.0 * t).sin()
                    + 0.3 * (two_pi * 12_000.0 * t).sin()
                    + 0.3 * (two_pi * 15_000.0 * t).sin();
                #[allow(clippy::cast_possible_truncation)]
                {
                    (value * 32_767.0).round() as i16
                }
            })
            .collect();
        let notched_facts = measure_signal(&stft, rate, &notched, 1024);
        let notched_density = notched_facts
            .spectral_hole_density
            .expect("a notched signal has a defined hole density");
        assert!(
            notched_density > dense_density,
            "a notch creates a hole: {notched_density} > {dense_density}"
        );
    }

    #[test]
    fn test_silent_facts_keep_every_spectrum_fact_unset() {
        let stft = StftForward::new();
        let rate: u32 = 44_100;
        let silence = vec![0_i16; rate as usize * 2];
        let facts = measure_signal(&stft, rate, &silence, 1024);
        assert!(facts.cutoff_hz.is_none());
        assert!(facts.cutoff_stability_share.is_none());
        assert!(facts.cutoff_spread_khz.is_none());
        assert!(facts.spectral_hole_density.is_none());
        assert!(facts.resample_fingerprint.is_none());
    }
}
