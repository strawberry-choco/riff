//! Acoustic fingerprint adapter: the library capability's
//! [`AudioFingerprinter`] port served over the symphonia decode stack and the
//! `chromaprint-next` engine (Gate 0 selected engine).
//!
//! One decode of the file feeds interleaved 16-bit PCM to the engine's
//! streaming API. The engine accepts any sample rate above 1 kHz and any
//! channel count and performs its own mono mix and resample to 11,025 Hz, so
//! the adapter hands over the decoder's native rate and channel count.
//!
//! The engine never crosses the port boundary: the adapter returns the raw
//! `u32` sub-fingerprint sequence, the compressed bytes the store persists,
//! the measured duration, and the algorithm version that produced them.

use crate::audio::decoder::SymphoniaDecoder;
use chromaprint::types::Algorithm;
use chromaprint::{Fingerprinter, fingerprint};
use riff_library::app::errors::LibraryError;
use riff_library::app::traits::{AudioFingerprinter, FingerprintOutcome, TrackFingerprint};
use std::path::Path;
use std::time::Duration;

/// The selected fingerprint algorithm. Changing it changes every fingerprint
/// and requires bumping [`CURRENT_ALGORITHM_VERSION`].
const FINGERPRINT_ALGORITHM: Algorithm = Algorithm::Test2;

/// Version stamped on every fingerprint this adapter produces. Derived from
/// the engine's algorithm selector (`Test2` is discriminant 1), so a change of
/// algorithm or fingerprint configuration moves the version with it.
pub const CURRENT_ALGORITHM_VERSION: u32 = FINGERPRINT_ALGORITHM as u32;

/// Frames decoded per step: large enough that the packet loop is I/O-bound,
/// small enough to stay allocation-flat. The sample buffer is sized as whole
/// frames (`frames * channels`) so a multi-channel stream never splits a
/// frame across calls.
const DECODE_CHUNK_FRAMES: usize = 8192;

/// The fingerprinter is stateless: every call opens its own decoder over a
/// fresh codec registry, exactly the way the loudness adapter does.
#[derive(Debug, Clone, Copy, Default)]
pub struct ChromaprintFingerprinter;

impl ChromaprintFingerprinter {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl AudioFingerprinter for ChromaprintFingerprinter {
    fn fingerprint_track(&self, path: &Path) -> Result<FingerprintOutcome, LibraryError> {
        let mut decoder = SymphoniaDecoder::new();
        let format = match decoder.open(path) {
            Ok(format) => format,
            Err(e) => {
                return Ok(FingerprintOutcome::Unreadable {
                    reason: format!("decode failed: {e}"),
                });
            }
        };

        let sample_rate = format.sample_rate;
        let channels = format.channels.max(1);
        let frame_samples = usize::from(channels);
        // A whole number of frames, so the interleaved channel layout is
        // preserved across decode calls for any channel count.
        let chunk_samples = DECODE_CHUNK_FRAMES * frame_samples;

        let mut engine = Fingerprinter::new(FINGERPRINT_ALGORITHM);
        engine
            .start(sample_rate, channels)
            .map_err(|e| LibraryError::Fingerprint(format!("engine start failed: {e}")))?;

        let mut chunk = vec![0.0_f32; chunk_samples];
        let mut pcm: Vec<i16> = Vec::with_capacity(chunk_samples);
        let mut decoded_frames: u64 = 0;

        loop {
            let written = match decoder.next_frames(&mut chunk) {
                Ok(0) => break,
                Ok(written) => written,
                Err(e) => {
                    return Ok(FingerprintOutcome::Unreadable {
                        reason: format!("decode failed: {e}"),
                    });
                }
            };
            debug_assert_eq!(
                written % frame_samples,
                0,
                "decoder returns whole interleaved frames"
            );
            decoded_frames += (written / frame_samples) as u64;
            pcm.clear();
            pcm.extend(
                chunk[..written]
                    .iter()
                    .map(|&sample| float_to_pcm16(sample)),
            );
            engine
                .feed(&pcm)
                .map_err(|e| LibraryError::Fingerprint(format!("engine feed failed: {e}")))?;
        }

        engine
            .finish()
            .map_err(|e| LibraryError::Fingerprint(format!("engine finish failed: {e}")))?;

        let rate = u64::from(sample_rate);
        let duration = Duration::from_secs(decoded_frames / rate)
            + Duration::from_nanos((decoded_frames % rate) * 1_000_000_000 / rate);
        let raw = engine.fingerprint();
        if raw.is_empty() {
            // The engine produced no sub-fingerprint: the audio is below its
            // minimum length (roughly 2.7 s at the internal frame geometry).
            return Ok(FingerprintOutcome::TooShort { duration });
        }

        let compressed = compress_raw(raw);
        Ok(FingerprintOutcome::Ready(TrackFingerprint {
            raw: raw.to_vec(),
            compressed,
            duration,
            algorithm_version: CURRENT_ALGORITHM_VERSION,
        }))
    }

    fn compress_fingerprint(&self, raw: &[u32]) -> Result<Vec<u8>, LibraryError> {
        Ok(compress_raw(raw))
    }

    fn decompress_fingerprint(&self, compressed: &[u8]) -> Result<Vec<u32>, LibraryError> {
        fingerprint::decompressor::decompress_raw(compressed)
            .map(|(raw, _algorithm)| raw)
            .map_err(|e| LibraryError::Fingerprint(format!("fingerprint decode failed: {e}")))
    }
}

/// Compress a raw sequence into the engine's raw binary BLOB format (not
/// base64 — the store persists these bytes directly).
fn compress_raw(raw: &[u32]) -> Vec<u8> {
    fingerprint::compressor::compress_raw(raw, FINGERPRINT_ALGORITHM as u8)
}

/// Convert one decoded `f32` sample to 16-bit PCM, clamped to full scale.
#[allow(clippy::cast_possible_truncation)]
fn float_to_pcm16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16
}
