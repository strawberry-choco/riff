//! Fidelity inspector adapter: decode one Track once through the analyzer's
//! decode path and hand back the bounded spectrogram grid and 100 ms-grid
//! short-term loudness histogram the Fidelity pane draws.
//!
//! The grid is aggregated from the same 4096-point Hann-windowed `realfft`
//! STFT the analyzer uses, taking the maximum energy inside each time column
//! and frequency row bucket, converting to dB relative to full scale, clamping
//! to -90..=0 dB, and scaling to 0..=255. The FFT is planned once per
//! inspector instance and reused for every frame. The inspector never writes
//! the Application Store or a file.

use ebur128::{EbuR128, Mode};
use realfft::num_complex::Complex;
use riff_library::app::errors::LibraryError;
use riff_library::domain::TrackId;
use riff_library::infra::ports::{FidelityInspector, Spectrogram, TrackInspection};
use std::path::Path;

use super::fidelity_analyzer::{
    RMS_FLOOR_DBFS, STFT_FRAME_SIZE, STFT_HALF_SPECTRUM_BINS, STFT_HOP_SIZE, StftForward,
    fidelity_error, hann_window, open_fidelity_stream,
};

/// The widest spectrogram grid returned to the Fidelity pane.
pub const MAX_SPECTROGRAM_WIDTH: u16 = 1024;
/// The tallest spectrogram grid returned to the Fidelity pane.
pub const MAX_SPECTROGRAM_HEIGHT: u16 = 256;
/// Bins in the short-term loudness histogram (0.5 LU from -60 to 0 LUFS).
pub const LOUDNESS_HISTOGRAM_BINS: usize = 120;

/// The bottom of the spectrogram's 90 dB display range, in dBFS.
const SPECTROGRAM_FLOOR_DB: f64 = -90.0;
/// The total spectrogram display range, in dB.
const SPECTROGRAM_RANGE_DB: f64 = 90.0;
/// The histogram's lowest labelled level, in LUFS.
const LOUDNESS_HISTOGRAM_LOW_LUFS: f64 = -60.0;
/// The histogram's highest labelled level, in LUFS.
const LOUDNESS_HISTOGRAM_HIGH_LUFS: f64 = 0.0;
/// Width of one histogram bin, in LU.
const LOUDNESS_HISTOGRAM_BIN_WIDTH_LU: f64 = 0.5;
/// EBU R128 absolute gate: short-term values at or below this are skipped.
const LOUDNESS_ABSOLUTE_GATE_LUFS: f64 = -70.0;
/// Short-term loudness samples only exist once the 3 s window is full.
const SHORT_TERM_GRID_BLOCKS: usize = 30;

/// The Fidelity inspector: plans its STFT once and decodes each Track once.
pub struct SymphoniaFidelityInspector {
    stft: StftForward,
}

impl SymphoniaFidelityInspector {
    /// Build an inspector and plan its 4096-point forward FFT once.
    #[must_use]
    pub fn new() -> Self {
        Self {
            stft: StftForward::new(),
        }
    }
}

impl Default for SymphoniaFidelityInspector {
    fn default() -> Self {
        Self::new()
    }
}

impl FidelityInspector for SymphoniaFidelityInspector {
    fn inspect_track(&self, id: &TrackId) -> Result<TrackInspection, LibraryError> {
        let path = Path::new(&id.0);
        let mut stream = open_fidelity_stream(path)?;
        let format = stream.info().clone();
        let mut grid = SpectrogramAccumulator::new(&self.stft, format.channels_usize);
        let mut histogram =
            LoudnessHistogram::new(path, format.sample_rate, format.channels_usize)?;
        let mut peak_abs = 0.0_f32;

        let outcome = stream.decode(path, |_buffer, scratch, frames| {
            for &sample in scratch {
                let magnitude = sample.abs();
                if magnitude > peak_abs {
                    peak_abs = magnitude;
                }
            }
            grid.feed(path, scratch, frames)?;
            histogram.feed(path, scratch, frames)?;
            Ok(())
        })?;

        let decoded_frames = outcome.decoded_frames;
        let silent = decoded_frames == 0 || peak_abs <= 0.0;
        let (width, height, values) = if silent {
            (
                1,
                MAX_SPECTROGRAM_HEIGHT,
                vec![0_u8; usize::from(MAX_SPECTROGRAM_HEIGHT)],
            )
        } else {
            grid.finish()
        };
        let loudness_histogram = if silent {
            vec![0_u16; LOUDNESS_HISTOGRAM_BINS]
        } else {
            histogram.finish()
        };

        Ok(TrackInspection {
            track_id: id.clone(),
            spectrogram: Spectrogram {
                width,
                height,
                values,
                max_frequency_hz: format.sample_rate / 2,
                duration_secs: duration_secs(decoded_frames, format.sample_rate),
            },
            loudness_histogram,
        })
    }
}

#[allow(clippy::cast_precision_loss)]
fn duration_secs(decoded_frames: u64, sample_rate: u32) -> f32 {
    if sample_rate == 0 {
        0.0
    } else {
        decoded_frames as f32 / sample_rate as f32
    }
}

/// Streaming spectrogram grid over fixed-size per-channel STFT buffers.
struct SpectrogramAccumulator<'a> {
    forward: &'a StftForward,
    channels: usize,
    window: Vec<f64>,
    /// Trailing samples per channel, at most one 4096-sample frame.
    pending: Vec<Vec<f64>>,
    windowed: Vec<f64>,
    spectrum: Vec<Complex<f64>>,
    scratch: Vec<Complex<f64>>,
    /// Per-bin maximum power across the channels of one time frame.
    frame_power: Vec<f64>,
    /// Per-frequency-row maximum power of the frame about to append.
    row_power: Vec<f64>,
    /// RMS threshold below which an STFT frame is not measured.
    rms_floor: f64,
    /// Row-major `column_count * rows` energy cells, at most 1024×256.
    columns: Vec<f32>,
    column_count: usize,
}

impl<'a> SpectrogramAccumulator<'a> {
    fn new(forward: &'a StftForward, channels: usize) -> Self {
        let rows = usize::from(MAX_SPECTROGRAM_HEIGHT);
        Self {
            forward,
            channels,
            window: hann_window(),
            pending: (0..channels)
                .map(|_| Vec::with_capacity(STFT_FRAME_SIZE))
                .collect(),
            windowed: vec![0.0; STFT_FRAME_SIZE],
            spectrum: vec![Complex::new(0.0, 0.0); STFT_HALF_SPECTRUM_BINS],
            scratch: vec![Complex::new(0.0, 0.0); forward.scratch_len()],
            frame_power: vec![0.0; STFT_HALF_SPECTRUM_BINS],
            row_power: vec![0.0; rows],
            rms_floor: 10f64.powf(RMS_FLOOR_DBFS / 20.0),
            columns: Vec::with_capacity(
                usize::from(MAX_SPECTROGRAM_WIDTH) * usize::from(MAX_SPECTROGRAM_HEIGHT),
            ),
            column_count: 0,
        }
    }

    /// Feed one decoded interleaved chunk, keeping every channel on the same
    /// time grid and aggregating STFT frames into time columns.
    fn feed(
        &mut self,
        path: &Path,
        interleaved: &[f32],
        frames: usize,
    ) -> Result<(), LibraryError> {
        let mut offset = 0;
        while offset < frames {
            let room = STFT_FRAME_SIZE - self.pending[0].len();
            let take = room.min(frames - offset);
            for channel in 0..self.channels {
                let pending = &mut self.pending[channel];
                for frame in offset..offset + take {
                    pending.push(f64::from(interleaved[frame * self.channels + channel]));
                }
            }
            offset += take;
            if self.pending[0].len() == STFT_FRAME_SIZE {
                self.process_frame(path)?;
            }
        }
        Ok(())
    }

    #[allow(clippy::cast_precision_loss)]
    fn process_frame(&mut self, path: &Path) -> Result<(), LibraryError> {
        self.frame_power.fill(0.0);
        let mut any_active = false;
        for channel in 0..self.channels {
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
            if rms < self.rms_floor {
                continue;
            }
            any_active = true;
            self.forward
                .transform(&mut self.windowed, &mut self.spectrum, &mut self.scratch)
                .map_err(|e| fidelity_error(path, format!("STFT transform failed: {e}")))?;
            for (bin, value) in self.spectrum.iter().enumerate() {
                let power = value.re * value.re + value.im * value.im;
                if power > self.frame_power[bin] {
                    self.frame_power[bin] = power;
                }
            }
        }
        if any_active {
            self.append_column();
        }
        for pending in &mut self.pending {
            pending.drain(..STFT_HOP_SIZE);
        }
        Ok(())
    }

    #[allow(clippy::cast_possible_truncation)]
    fn append_column(&mut self) {
        let rows = usize::from(MAX_SPECTROGRAM_HEIGHT);
        for row in 0..rows {
            let start = row * STFT_HALF_SPECTRUM_BINS / rows;
            let end = (((row + 1) * STFT_HALF_SPECTRUM_BINS / rows).max(start + 1))
                .min(STFT_HALF_SPECTRUM_BINS);
            let mut max = 0.0_f64;
            for &power in &self.frame_power[start..end] {
                if power > max {
                    max = power;
                }
            }
            self.row_power[row] = max;
        }

        let max_columns = usize::from(MAX_SPECTROGRAM_WIDTH);
        if self.column_count == max_columns {
            let half = max_columns / 2;
            for column in 0..half {
                for row in 0..rows {
                    let left = self.columns[(column * 2) * rows + row];
                    let right = self.columns[(column * 2 + 1) * rows + row];
                    self.columns[column * rows + row] = left.max(right);
                }
            }
            self.columns.truncate(half * rows);
            self.column_count = half;
        }

        for &power in &self.row_power {
            self.columns.push(power as f32);
        }
        self.column_count += 1;
    }

    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn finish(self) -> (u16, u16, Vec<u8>) {
        let height = MAX_SPECTROGRAM_HEIGHT;
        let rows = usize::from(height);
        if self.column_count == 0 {
            return (1, height, vec![0_u8; rows]);
        }
        let width = u16::try_from(self.column_count).unwrap_or(MAX_SPECTROGRAM_WIDTH);
        let full_scale_power = (STFT_FRAME_SIZE as f64 / 4.0).powi(2);
        let mut values = Vec::with_capacity(self.column_count * rows);
        for &power in &self.columns {
            let power = f64::from(power);
            let db = if power > 0.0 && power.is_finite() {
                10.0 * (power / full_scale_power).log10()
            } else {
                SPECTROGRAM_FLOOR_DB
            };
            let clamped = db.clamp(SPECTROGRAM_FLOOR_DB, 0.0);
            let scaled = ((clamped - SPECTROGRAM_FLOOR_DB) / SPECTROGRAM_RANGE_DB * 255.0).round();
            values.push(scaled as u8);
        }
        (width, height, values)
    }
}

/// 100 ms-grid short-term loudness histogram over 120 half-LU bins.
struct LoudnessHistogram {
    meter: EbuR128,
    channels: usize,
    grid_frames: usize,
    pending: Vec<f32>,
    blocks_fed: usize,
    bins: Vec<u16>,
}

impl LoudnessHistogram {
    fn new(path: &Path, sample_rate: u32, channels: usize) -> Result<Self, LibraryError> {
        let meter_channels = u32::try_from(channels)
            .map_err(|_| fidelity_error(path, "channel count out of range"))?;
        let meter = EbuR128::new(meter_channels, sample_rate, Mode::S)
            .map_err(|e| fidelity_error(path, format!("meter init failed: {e}")))?;
        let grid_frames = (sample_rate as usize + 5) / 10;
        Ok(Self {
            meter,
            channels,
            grid_frames,
            pending: Vec::with_capacity(grid_frames * channels),
            blocks_fed: 0,
            bins: vec![0_u16; LOUDNESS_HISTOGRAM_BINS],
        })
    }

    fn feed(
        &mut self,
        path: &Path,
        interleaved: &[f32],
        frames: usize,
    ) -> Result<(), LibraryError> {
        let mut offset = 0;
        while offset < frames {
            let pending_frames = self.pending.len() / self.channels;
            let take = (self.grid_frames - pending_frames).min(frames - offset);
            let start = offset * self.channels;
            let end = (offset + take) * self.channels;
            if pending_frames == 0 && take == self.grid_frames {
                self.add_block(path, &interleaved[start..end])?;
            } else {
                self.pending.extend_from_slice(&interleaved[start..end]);
                if self.pending.len() == self.grid_frames * self.channels {
                    self.flush_pending(path)?;
                }
            }
            offset += take;
        }
        Ok(())
    }

    fn add_block(&mut self, path: &Path, block: &[f32]) -> Result<(), LibraryError> {
        let Self {
            meter,
            blocks_fed,
            bins,
            ..
        } = self;
        meter
            .add_frames_f32(block)
            .map_err(|e| fidelity_error(path, format!("metering failed: {e}")))?;
        *blocks_fed += 1;
        record_short_term(path, meter, *blocks_fed, bins)
    }

    fn flush_pending(&mut self, path: &Path) -> Result<(), LibraryError> {
        let Self {
            meter,
            pending,
            blocks_fed,
            bins,
            ..
        } = self;
        meter
            .add_frames_f32(pending)
            .map_err(|e| fidelity_error(path, format!("metering failed: {e}")))?;
        pending.clear();
        *blocks_fed += 1;
        record_short_term(path, meter, *blocks_fed, bins)
    }

    fn finish(self) -> Vec<u16> {
        self.bins
    }
}

fn record_short_term(
    path: &Path,
    meter: &EbuR128,
    blocks_fed: usize,
    bins: &mut [u16],
) -> Result<(), LibraryError> {
    if blocks_fed < SHORT_TERM_GRID_BLOCKS {
        return Ok(());
    }
    let lufs = meter
        .loudness_shortterm()
        .map_err(|e| fidelity_error(path, format!("short-term loudness failed: {e}")))?;
    if lufs.is_finite() && lufs > LOUDNESS_ABSOLUTE_GATE_LUFS {
        let bin = histogram_bin(lufs);
        bins[bin] = bins[bin].saturating_add(1);
    }
    Ok(())
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn histogram_bin(lufs: f64) -> usize {
    if lufs >= LOUDNESS_HISTOGRAM_HIGH_LUFS {
        return LOUDNESS_HISTOGRAM_BINS - 1;
    }
    if lufs <= LOUDNESS_HISTOGRAM_LOW_LUFS {
        return 0;
    }
    let index = ((lufs - LOUDNESS_HISTOGRAM_LOW_LUFS) / LOUDNESS_HISTOGRAM_BIN_WIDTH_LU).floor();
    (index as usize).min(LOUDNESS_HISTOGRAM_BINS - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn test_forward_plan_is_created_once_per_inspector_instance() {
        let inspector = SymphoniaFidelityInspector::new();
        let before = Arc::as_ptr(&inspector.stft.plan);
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
        let id = TrackId(path.to_string_lossy().into_owned());
        let _ = inspector.inspect_track(&id);
        let after = Arc::as_ptr(&inspector.stft.plan);
        assert_eq!(
            before, after,
            "the inspector's forward plan must not be rebuilt"
        );
    }

    #[test]
    fn test_histogram_bins_map_the_ends_and_floor() {
        assert_eq!(histogram_bin(-60.0), 0);
        assert_eq!(histogram_bin(-60.01), 0);
        assert_eq!(histogram_bin(-59.5), 1);
        assert_eq!(histogram_bin(-40.0), 40);
        assert_eq!(histogram_bin(-0.01), 119);
        assert_eq!(histogram_bin(0.0), 119);
        assert_eq!(histogram_bin(5.0), 119);
    }
}
