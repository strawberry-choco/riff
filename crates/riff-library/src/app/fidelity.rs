//! Fidelity Passport application code: the analysis version, the finding
//! rules, the mask, and the shared sentence formatter.
//!
//! The rules here are PURE and side-effect-free: they read a
//! [`FindingInput`] and return [`Finding`]s, nothing else. The pass (ticket
//! 04) wires them into the stored row; nothing in this module touches the
//! store, the pass, the views, or the frontend.
//!
//! Findings are evidence, never a grade. Every provenance finding is named
//! `Possible`, carries no probability, and never calls a file `fake`. The
//! only clean result is `No flags found` at the display layer; no rule here
//! ever produces praise for a clean file.

use riff_persistence::fidelity::{FidelityFacts, FidelityStatus, IntegrityOutcome};

/// The analysis version stamped on every Fidelity Passport row this build
/// produces. A stored row at another version is treated as unanalyzed; bump
/// this whenever a measurement rule, a finding rule, or a threshold changes.
pub const FIDELITY_ANALYSIS_VERSION: u32 = 1;

// --- Gate 0 calibrated thresholds -------------------------------------------
//
// Every constant below was calibrated against the whole labeled Gate 0
// fixture corpus (`crates/riff-infra/tests/fixtures/fidelity/`, 27 fixtures,
// labels committed before any detector ran), never tuned to one file. The
// record with the per-fixture measurements that justify each value lives in
// `.scratch/sound-quality-analyzer/gate-0.md`. Changing any of them is a
// finding-rule change: bump [`FIDELITY_ANALYSIS_VERSION`].

/// A spectrum that stops below this frequency is transcode evidence; at or
/// above it — including the 19.5–20.7 kHz ambiguity band, where a genuine
/// 20 kHz brickwall and a 320 kbps MP3 are not reliably distinguishable —
/// it never fires. Calibration: every corpus transcode that shows a cutoff
/// (MP3 128/192, VBR V2, AAC 128) stops at or below 19.2 kHz, while every
/// genuine 44.1 kHz corpus file except the deliberate 18 kHz brickwall
/// carries content to Nyquist (22.05 kHz).
pub const TRANSCODE_CUTOFF_HZ: f64 = 19_500.0;

/// Minimum spectral-edge steepness (-20 dB to -60 dB, dB per octave) for the
/// transcode rule: encoder lowpasses are brickwalls, genuine masters roll
/// off gently. At or above fires. Calibration: the corpus transcodes with a
/// cutoff measure at or above 100 dB/octave; the dark-acoustic genuine
/// master, whose low bandwidth could otherwise look like a transcode, sits
/// far below it.
pub const TRANSCODE_MIN_EDGE_DB_PER_OCTAVE: f64 = 60.0;

/// Minimum share of non-silent frames whose strongest above-floor bin is at
/// least 75 dB below the frame peak for the transcode rule: a dead spectrum
/// above the cutoff across (nearly) every frame is encoder evidence. At or
/// above fires. Calibration: corpus transcodes with a cutoff measure near
/// 1.0; genuine masters with a cutoff measure well below.
pub const TRANSCODE_MIN_DEAD_ZONE_SHARE: f64 = 0.70;

/// The transcode rule never reads a file below this rate: a genuine 32 kHz
/// file ends at 16 kHz because that is Nyquist, which is not a transcode
/// signal. At or above is required.
pub const TRANSCODE_MIN_SAMPLE_RATE_HZ: u32 = 44_100;

/// A hi-res file whose whole spectrum fits at or below this frequency is
/// upscale evidence. Above it the file carries real ultrasonic content.
/// Calibration: both corpus upscale fixtures (44.1→96 and 48→96 resamples)
/// stop at or below 30 kHz, and every genuine hi-res master carries content
/// past it or no dead zone.
pub const UPSCALE_MAX_BANDWIDTH_HZ: f64 = 30_000.0;

/// Minimum dead-zone share for the upscale rule (same measurement as the
/// transcode rule): resampled files are silent above the copied band on
/// every frame. At or above fires.
pub const UPSCALE_MIN_DEAD_ZONE_SHARE: f64 = 0.70;

/// An upscale never fires when the measured bandwidth already reaches this
/// fraction of Nyquist: real hi-res content lives there, and the rule must
/// not call a genuine 96 kHz master upsampled. Strictly below is required.
pub const UPSCALE_MAX_BANDWIDTH_FRACTION_OF_NYQUIST: f64 = 0.9;

/// Minimum truncation shortfall in seconds: a shortfall the listener cannot
/// hear is not a finding. At least this much is required.
pub const TRUNCATION_MIN_SECONDS: f64 = 0.5;

/// Minimum truncation shortfall as a share of the expected frames, applied
/// together with [`TRUNCATION_MIN_SECONDS`]: both conditions must hold.
/// Calibration: the corpus truncated fixture loses about 5 percent of its
/// frames (about 12 s of a 4-minute file); a dropped final buffer is well
/// under both bars.
pub const TRUNCATION_MIN_SHARE: f64 = 0.01;

/// The declared bit depth a `PossibleInflatedBitDepth` finding is measured
/// against: declared bits above this combined with effective bits at or
/// below it is padding evidence.
pub const INFLATED_BASELINE_BITS: u16 = 16;

/// The reason a failed row reports when the analysis stored none.
pub const UNKNOWN_ERROR_REASON: &str = "Unknown error";

/// Everything the finding rules read: the row's status, its measured facts
/// when the row carries them, and the stored failure reason for failed rows.
///
/// [`FidelityStatus::Failed`] rows carry `facts = None` and their reason in
/// `error`; a `Failed` input that carries facts anyway still yields only
/// [`Finding::Unreadable`], and `Ready`/`Silent` inputs never yield one.
/// With `facts` absent, no rule fires and nothing is invented.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FindingInput<'a> {
    /// The typed analysis outcome the rules branch on.
    pub status: FidelityStatus,
    /// Measured facts (`Some` exactly for `Ready` and `Silent` rows).
    pub facts: Option<&'a FidelityFacts>,
    /// Why the analysis failed (`Some` only on `Failed` rows).
    pub error: Option<&'a str>,
}

/// One evidence-backed Fidelity Passport finding.
///
/// The three direct measurements ([`Finding::Clipped`],
/// [`Finding::IntegrityMismatch`], [`Finding::Truncated`]) state what was
/// measured. The provenance findings are guesses and are all named
/// `Possible`; none carries a probability, a confidence colour, or a `fake`
/// label.
#[derive(Debug, Clone, PartialEq)]
pub enum Finding {
    /// Lossless audio contains samples at or above the clip threshold.
    Clipped {
        /// Samples at or above 0.999 full scale.
        samples: u64,
        /// Runs of at least three consecutive clipped samples.
        runs: u64,
    },
    /// The container's checksum did not match the decoded audio.
    IntegrityMismatch,
    /// The container declares more frames than the decode produced.
    Truncated {
        /// Frames actually decoded.
        decoded_frames: u64,
        /// Frames the container declares.
        expected_frames: u64,
    },
    /// The spectrum stops at a lossy-encoder cutoff with encoder-typical
    /// steepness and a dead zone above it.
    PossibleTranscode {
        /// The measured frequency the spectrum stops at.
        cutoff_hz: f64,
        /// The measured -20 dB to -60 dB edge steepness.
        edge_db_per_octave: f64,
    },
    /// A hi-res file whose spectrum fits inside the lossy-copy band with a
    /// dead zone above it — evidence of an upscaled source, with the
    /// documented alternative cause that a dark or narrow-band master can
    /// look the same.
    PossibleUpscale {
        /// The measured frequency the spectrum stops at.
        bandwidth_hz: f64,
        /// The file's sample rate.
        sample_rate: u32,
    },
    /// A file declaring more bits than its samples actually carry.
    PossibleInflatedBitDepth {
        /// The declared (container) bit depth.
        declared_bits: u16,
        /// The measured effective bit depth.
        effective_bits: u16,
    },
    /// The analysis failed; the reason is the stored error, or
    /// [`UNKNOWN_ERROR_REASON`] when none was stored.
    Unreadable {
        /// Why the analysis failed.
        reason: String,
    },
}

impl Finding {
    /// The stable kind name used by the Gate 0 labels and records; the
    /// display wording lives in [`finding_sentence`].
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Clipped { .. } => "Clipped",
            Self::IntegrityMismatch => "IntegrityMismatch",
            Self::Truncated { .. } => "Truncated",
            Self::PossibleTranscode { .. } => "PossibleTranscode",
            Self::PossibleUpscale { .. } => "PossibleUpscale",
            Self::PossibleInflatedBitDepth { .. } => "PossibleInflatedBitDepth",
            Self::Unreadable { .. } => "Unreadable",
        }
    }

    /// The mask bit this finding contributes to `finding_mask`.
    #[must_use]
    pub fn mask_bit(&self) -> u64 {
        match self {
            Self::Clipped { .. } => 1 << 0,
            Self::IntegrityMismatch => 1 << 1,
            Self::Truncated { .. } => 1 << 2,
            Self::PossibleTranscode { .. } => 1 << 3,
            Self::PossibleUpscale { .. } => 1 << 4,
            Self::PossibleInflatedBitDepth { .. } => 1 << 5,
            Self::Unreadable { .. } => 1 << 6,
        }
    }
}

/// The mask bit for each finding kind: bit 0 `Clipped`, 1
/// `IntegrityMismatch`, 2 `Truncated`, 3 `PossibleTranscode`, 4
/// `PossibleUpscale`, 5 `PossibleInflatedBitDepth`, 6 `Unreadable`; higher
/// bits stay unused.
///
/// [`finding_mask`] is exactly the OR of these bits over [`findings`], so the
/// two cannot drift apart.
#[must_use]
pub fn finding_mask(input: &FindingInput<'_>) -> u64 {
    findings(input)
        .iter()
        .fold(0_u64, |mask, finding| mask | finding.mask_bit())
}

/// Apply every finding rule to one [`FindingInput`].
///
/// A `Failed` row yields exactly one [`Finding::Unreadable`] and nothing
/// else. `Ready` and `Silent` rows apply the measurement rules to their
/// facts; with no facts, or with facts that carry no evidence, nothing
/// fires. A missing cutoff produces no finding — and no praise.
#[must_use]
pub fn findings(input: &FindingInput<'_>) -> Vec<Finding> {
    if input.status == FidelityStatus::Failed {
        let reason = input.error.unwrap_or(UNKNOWN_ERROR_REASON);
        return vec![Finding::Unreadable {
            reason: reason.to_owned(),
        }];
    }
    let Some(facts) = input.facts else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if facts.codec.is_lossless() && facts.clipped_samples > 0 {
        out.push(Finding::Clipped {
            samples: facts.clipped_samples,
            runs: facts.clipped_runs,
        });
    }
    if facts.integrity == IntegrityOutcome::Mismatch {
        out.push(Finding::IntegrityMismatch);
    }
    if is_truncated(facts) {
        out.push(Finding::Truncated {
            decoded_frames: facts.decoded_frames,
            expected_frames: facts
                .expected_frames
                .expect("is_truncated checked expected_frames"),
        });
    }
    if let Some((cutoff_hz, edge_db_per_octave)) = transcode_evidence(facts) {
        out.push(Finding::PossibleTranscode {
            cutoff_hz,
            edge_db_per_octave,
        });
    }
    if let Some(bandwidth_hz) = upscale_evidence(facts) {
        out.push(Finding::PossibleUpscale {
            bandwidth_hz,
            sample_rate: facts.sample_rate,
        });
    }
    if facts.codec.is_lossless()
        && facts
            .bit_depth
            .is_some_and(|bits| bits > INFLATED_BASELINE_BITS)
        && facts
            .effective_bit_depth
            .is_some_and(|bits| bits <= INFLATED_BASELINE_BITS)
    {
        out.push(Finding::PossibleInflatedBitDepth {
            declared_bits: facts.bit_depth.expect("checked bit_depth"),
            effective_bits: facts
                .effective_bit_depth
                .expect("checked effective_bit_depth"),
        });
    }
    out
}

/// The truncation rule: both frame counts present and the shortfall at least
/// [`TRUNCATION_MIN_SECONDS`] AND at least [`TRUNCATION_MIN_SHARE`] of the
/// expected frames. A dropped final buffer stays under both bars.
fn is_truncated(facts: &FidelityFacts) -> bool {
    let Some(expected_frames) = facts.expected_frames else {
        return false;
    };
    let shortfall = expected_frames.saturating_sub(facts.decoded_frames);
    if shortfall == 0 {
        return false;
    }
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )] // frame counts fit f64 exactly below 2^53
    let shortfall_f64 = shortfall as f64;
    #[allow(clippy::cast_precision_loss)] // same bound as above
    let expected_f64 = expected_frames as f64;
    shortfall_f64 >= TRUNCATION_MIN_SECONDS * f64::from(facts.sample_rate)
        && shortfall_f64 >= TRUNCATION_MIN_SHARE * expected_f64
}

/// The transcode evidence: a lossless codec at or above
/// [`TRANSCODE_MIN_SAMPLE_RATE_HZ`] whose measured bandwidth sits below
/// [`TRANSCODE_CUTOFF_HZ`] with an edge at or above
/// [`TRANSCODE_MIN_EDGE_DB_PER_OCTAVE`] and a dead-zone share at or above
/// [`TRANSCODE_MIN_DEAD_ZONE_SHARE`]. Any missing measurement is no
/// evidence, and a bandwidth at or above the cutoff — including the
/// 19.5–20.7 kHz ambiguity band — never fires.
fn transcode_evidence(facts: &FidelityFacts) -> Option<(f64, f64)> {
    if !facts.codec.is_lossless() || facts.sample_rate < TRANSCODE_MIN_SAMPLE_RATE_HZ {
        return None;
    }
    let cutoff_hz = facts.bandwidth_hz?;
    if cutoff_hz >= TRANSCODE_CUTOFF_HZ {
        return None;
    }
    let edge_db_per_octave = facts.edge_db_per_octave?;
    if edge_db_per_octave < TRANSCODE_MIN_EDGE_DB_PER_OCTAVE {
        return None;
    }
    let dead_zone_share = facts.dead_zone_share?;
    if dead_zone_share < TRANSCODE_MIN_DEAD_ZONE_SHARE {
        return None;
    }
    Some((cutoff_hz, edge_db_per_octave))
}

/// The upscale evidence: a lossless codec above 48 kHz whose measured
/// bandwidth fits at or below [`UPSCALE_MAX_BANDWIDTH_HZ`] and strictly
/// below [`UPSCALE_MAX_BANDWIDTH_FRACTION_OF_NYQUIST`] of Nyquist, with a
/// dead-zone share at or above [`UPSCALE_MIN_DEAD_ZONE_SHARE`]. A missing
/// measurement, real ultrasonic content, or a lossy codec is no evidence.
fn upscale_evidence(facts: &FidelityFacts) -> Option<f64> {
    if !facts.codec.is_lossless() || facts.sample_rate <= 48_000 {
        return None;
    }
    let bandwidth_hz = facts.bandwidth_hz?;
    let nyquist_hz = f64::from(facts.sample_rate) / 2.0;
    if bandwidth_hz > UPSCALE_MAX_BANDWIDTH_HZ
        || bandwidth_hz >= UPSCALE_MAX_BANDWIDTH_FRACTION_OF_NYQUIST * nyquist_hz
    {
        return None;
    }
    let dead_zone_share = facts.dead_zone_share?;
    if dead_zone_share < UPSCALE_MIN_DEAD_ZONE_SHARE {
        return None;
    }
    Some(bandwidth_hz)
}

/// The one shared sentence formatter for a finding: Properties and the
/// Fidelity pane both call this so the wording cannot drift between
/// surfaces. The tests pin the exact strings.
///
/// `sample_rate_hz` converts truncation frame counts into durations; pass
/// the row's measured rate (the `Truncated` finding only exists when facts
/// carried one).
#[must_use]
pub fn finding_sentence(finding: &Finding, sample_rate_hz: u32) -> String {
    match finding {
        Finding::Clipped { samples, runs } => {
            format!("Clipped: {samples} samples in {runs} runs.")
        }
        Finding::IntegrityMismatch => {
            "FLAC checksum mismatch. The audio does not match the checksum the encoder wrote."
                .to_owned()
        }
        Finding::Truncated {
            decoded_frames,
            expected_frames,
        } => format!(
            "Decoded {} of a {} file.",
            duration_mmss(*decoded_frames, sample_rate_hz),
            duration_mmss(*expected_frames, sample_rate_hz),
        ),
        Finding::PossibleTranscode { cutoff_hz, .. } => format!(
            "Possible transcode: the spectrum stops near {:.1} kHz.",
            cutoff_hz / 1000.0
        ),
        Finding::PossibleUpscale {
            bandwidth_hz,
            sample_rate,
        } => format!(
            "Possible upscale: little content above {:.1} kHz in a {} kHz file.",
            bandwidth_hz / 1000.0,
            sample_rate / 1000
        ),
        Finding::PossibleInflatedBitDepth {
            declared_bits,
            effective_bits,
        } => format!(
            "Possible inflated bit depth: {declared_bits}-bit container using about {effective_bits} bits."
        ),
        Finding::Unreadable { reason } => {
            format!("Could not analyze this file. {reason}")
        }
    }
}

/// Format a frame count as `m:ss` at the given rate, truncating sub-second
/// remainder (`221.4 s` reads `3:41`): a duration line states the decoded
/// span, not the next second.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)] // frame counts fit f64 exactly below 2^53; `floor` then bounds the total
fn duration_mmss(frames: u64, sample_rate_hz: u32) -> String {
    let seconds = if sample_rate_hz == 0 {
        0.0
    } else {
        frames as f64 / f64::from(sample_rate_hz)
    };
    let total = seconds.floor() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use riff_persistence::fidelity::AudioCodec;

    /// Full-band genuine 44.1 kHz/16 facts with every optional measurement
    /// present; each test narrows the field it studies.
    fn fullband_facts() -> FidelityFacts {
        FidelityFacts {
            codec: AudioCodec::Flac,
            sample_rate: 44_100,
            channels: 2,
            bit_depth: Some(16),
            bitrate_bps: None,
            loudness_lufs: Some(-14.2),
            true_peak_dbtp: Some(-1.1),
            sample_peak_dbfs: Some(-0.9),
            loudness_range_lu: Some(8.4),
            plr_lu: Some(13.1),
            clipped_samples: 0,
            clipped_runs: 0,
            bandwidth_hz: Some(22_050.0),
            edge_db_per_octave: Some(5.0),
            dead_zone_share: Some(0.0),
            effective_bit_depth: Some(16),
            expected_frames: Some(176_400),
            decoded_frames: 176_400,
            integrity: IntegrityOutcome::Verified,
        }
    }

    /// The analyzer's silent-facts shape: the file facts survive, every
    /// signal number is `None`, nothing is zeroed into a fake measurement.
    fn silent_facts() -> FidelityFacts {
        FidelityFacts {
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
            ..fullband_facts()
        }
    }

    fn ready(facts: &FidelityFacts) -> FindingInput<'_> {
        FindingInput {
            status: FidelityStatus::Ready,
            facts: Some(facts),
            error: None,
        }
    }

    fn silent(facts: &FidelityFacts) -> FindingInput<'_> {
        FindingInput {
            status: FidelityStatus::Silent,
            facts: Some(facts),
            error: None,
        }
    }

    fn failed(error: Option<&str>) -> FindingInput<'_> {
        FindingInput {
            status: FidelityStatus::Failed,
            facts: None,
            error,
        }
    }

    fn kinds(input: &FindingInput<'_>) -> Vec<&'static str> {
        findings(input).iter().map(Finding::kind).collect()
    }

    // --- Clipped ---

    #[test]
    fn clipped_fires_for_lossless_samples_above_zero() {
        let mut facts = fullband_facts();
        facts.clipped_samples = 412;
        facts.clipped_runs = 7;
        assert_eq!(kinds(&ready(&facts)), ["Clipped"]);
        match &findings(&ready(&facts))[0] {
            Finding::Clipped { samples, runs } => {
                assert_eq!(*samples, 412);
                assert_eq!(*runs, 7);
            }
            other => panic!("expected Clipped, got {other:?}"),
        }
    }

    #[test]
    fn clipped_boundary_zero_samples_does_not_fire() {
        let mut facts = fullband_facts();
        facts.clipped_samples = 0;
        facts.clipped_runs = 3;
        assert!(findings(&ready(&facts)).is_empty());
    }

    #[test]
    fn clipped_never_fires_for_a_lossy_codec() {
        let mut facts = fullband_facts();
        facts.codec = AudioCodec::Mp3;
        facts.clipped_samples = 412;
        facts.clipped_runs = 7;
        assert!(findings(&ready(&facts)).is_empty());
    }

    // --- IntegrityMismatch ---

    #[test]
    fn integrity_mismatch_fires_only_on_mismatch() {
        for (integrity, expected) in [
            (IntegrityOutcome::Verified, false),
            (IntegrityOutcome::Mismatch, true),
            (IntegrityOutcome::NoChecksum, false),
            (IntegrityOutcome::NotApplicable, false),
        ] {
            let mut facts = fullband_facts();
            facts.integrity = integrity;
            let fired = kinds(&ready(&facts)).contains(&"IntegrityMismatch");
            assert_eq!(fired, expected, "integrity {integrity:?}");
        }
    }

    #[test]
    fn missing_checksum_is_a_row_fact_not_an_integrity_finding() {
        let mut facts = fullband_facts();
        facts.integrity = IntegrityOutcome::NoChecksum;
        assert!(findings(&ready(&facts)).is_empty());
    }

    // --- Truncated ---

    #[test]
    fn truncated_fires_when_shortfall_reaches_both_tolerances() {
        // 22_050 frames at 44.1 kHz is exactly 0.5 s and exactly 1 percent
        // of 2_205_000 expected frames: the both-at-least boundary fires.
        let mut facts = fullband_facts();
        facts.expected_frames = Some(2_205_000);
        facts.decoded_frames = 2_182_950;
        assert_eq!(kinds(&ready(&facts)), ["Truncated"]);
    }

    #[test]
    fn truncated_needs_the_half_second_tolerance() {
        // 1 percent of 220_500 expected frames is 2_205 frames, but that is
        // 0.05 s: under the time bar, no finding.
        let mut facts = fullband_facts();
        facts.expected_frames = Some(220_500);
        facts.decoded_frames = 218_295;
        assert!(findings(&ready(&facts)).is_empty());
    }

    #[test]
    fn truncated_needs_the_one_percent_tolerance() {
        // 22_050 frames is exactly 0.5 s but 0.5 percent of 4_410_000:
        // under the share bar, no finding.
        let mut facts = fullband_facts();
        facts.expected_frames = Some(4_410_000);
        facts.decoded_frames = 4_387_950;
        assert!(findings(&ready(&facts)).is_empty());
    }

    #[test]
    fn truncated_needs_a_shortfall() {
        let mut facts = fullband_facts();
        facts.decoded_frames = facts.expected_frames.expect("declared");
        assert!(findings(&ready(&facts)).is_empty());
    }

    #[test]
    fn truncated_needs_an_expected_frame_count() {
        // A silent row's facts carry no expected count: nothing to compare,
        // nothing invented.
        let mut facts = silent_facts();
        facts.integrity = IntegrityOutcome::Verified;
        assert!(findings(&silent(&facts)).is_empty());
    }

    // --- PossibleTranscode ---

    /// Sharp full-band-less facts shaped like a lossy encoder lowpass.
    fn transcode_facts() -> FidelityFacts {
        let mut facts = fullband_facts();
        facts.bandwidth_hz = Some(16_900.0);
        facts.edge_db_per_octave = Some(120.0);
        facts.dead_zone_share = Some(0.97);
        facts
    }

    #[test]
    fn transcode_fires_below_the_calibrated_cutoff_with_all_evidence() {
        assert_eq!(kinds(&ready(&transcode_facts())), ["PossibleTranscode"]);
        match &findings(&ready(&transcode_facts()))[0] {
            Finding::PossibleTranscode {
                cutoff_hz,
                edge_db_per_octave,
            } => {
                assert!((cutoff_hz - 16_900.0).abs() < f64::EPSILON);
                assert!((edge_db_per_octave - 120.0).abs() < f64::EPSILON);
            }
            other => panic!("expected PossibleTranscode, got {other:?}"),
        }
    }

    #[test]
    fn transcode_never_fires_at_or_above_the_cutoff() {
        for bandwidth in [TRANSCODE_CUTOFF_HZ, 20_000.0, 20_700.0, 22_050.0] {
            let mut facts = transcode_facts();
            facts.bandwidth_hz = Some(bandwidth);
            assert!(
                !kinds(&ready(&facts)).contains(&"PossibleTranscode"),
                "bandwidth {bandwidth} must stay outside the rule"
            );
        }
    }

    #[test]
    fn transcode_edge_boundary_is_at_or_above() {
        for edge in [TRANSCODE_MIN_EDGE_DB_PER_OCTAVE, 60.1, 200.0] {
            let mut facts = transcode_facts();
            facts.edge_db_per_octave = Some(edge);
            assert!(
                kinds(&ready(&facts)).contains(&"PossibleTranscode"),
                "edge {edge} must fire"
            );
        }
        let mut soft = transcode_facts();
        soft.edge_db_per_octave = Some(59.9);
        assert!(!kinds(&ready(&soft)).contains(&"PossibleTranscode"));
    }

    #[test]
    fn transcode_dead_zone_boundary_is_at_or_above() {
        for share in [TRANSCODE_MIN_DEAD_ZONE_SHARE, 0.71, 1.0] {
            let mut facts = transcode_facts();
            facts.dead_zone_share = Some(share);
            assert!(
                kinds(&ready(&facts)).contains(&"PossibleTranscode"),
                "share {share} must fire"
            );
        }
        let mut sparse = transcode_facts();
        sparse.dead_zone_share = Some(0.69);
        assert!(!kinds(&ready(&sparse)).contains(&"PossibleTranscode"));
    }

    #[test]
    fn transcode_sample_rate_boundary_excludes_low_rates() {
        // A genuine 32 kHz file ends at 16 kHz because that is Nyquist: the
        // same sharp spectrum at a low rate is not a transcode signal.
        let mut low_rate = transcode_facts();
        low_rate.sample_rate = 32_000;
        low_rate.bandwidth_hz = Some(16_000.0);
        assert!(!kinds(&ready(&low_rate)).contains(&"PossibleTranscode"));

        let mut at_boundary = transcode_facts();
        at_boundary.sample_rate = TRANSCODE_MIN_SAMPLE_RATE_HZ;
        assert!(kinds(&ready(&at_boundary)).contains(&"PossibleTranscode"));
    }

    #[test]
    fn transcode_never_fires_for_a_lossy_codec() {
        let mut facts = transcode_facts();
        facts.codec = AudioCodec::Aac;
        assert!(!kinds(&ready(&facts)).contains(&"PossibleTranscode"));
    }

    #[test]
    fn transcode_never_fires_on_a_missing_measurement() {
        for (field, value) in [("bandwidth", None), ("edge", None), ("dead_zone", None)] {
            let mut facts = transcode_facts();
            match field {
                "bandwidth" => facts.bandwidth_hz = value,
                "edge" => facts.edge_db_per_octave = value,
                _ => facts.dead_zone_share = value,
            }
            assert!(
                !kinds(&ready(&facts)).contains(&"PossibleTranscode"),
                "a missing {field} is no evidence"
            );
        }
    }

    // --- PossibleUpscale ---

    /// 96 kHz facts whose spectrum stops just above the copied band.
    fn upscale_facts() -> FidelityFacts {
        let mut facts = fullband_facts();
        facts.sample_rate = 96_000;
        facts.bandwidth_hz = Some(21_800.0);
        facts.edge_db_per_octave = Some(6.0);
        facts.dead_zone_share = Some(0.95);
        facts.expected_frames = Some(384_000);
        facts.decoded_frames = 384_000;
        facts
    }

    #[test]
    fn upscale_fires_for_a_copied_band_inside_a_hi_res_file() {
        assert_eq!(kinds(&ready(&upscale_facts())), ["PossibleUpscale"]);
        match &findings(&ready(&upscale_facts()))[0] {
            Finding::PossibleUpscale {
                bandwidth_hz,
                sample_rate,
            } => {
                assert!((bandwidth_hz - 21_800.0).abs() < f64::EPSILON);
                assert_eq!(*sample_rate, 96_000);
            }
            other => panic!("expected PossibleUpscale, got {other:?}"),
        }
    }

    #[test]
    fn upscale_bandwidth_boundary_is_at_or_below_30khz() {
        let mut at_limit = upscale_facts();
        at_limit.bandwidth_hz = Some(UPSCALE_MAX_BANDWIDTH_HZ);
        assert!(kinds(&ready(&at_limit)).contains(&"PossibleUpscale"));

        let mut above_limit = upscale_facts();
        above_limit.bandwidth_hz = Some(30_001.0);
        assert!(!kinds(&ready(&above_limit)).contains(&"PossibleUpscale"));
    }

    #[test]
    fn upscale_never_fires_when_bandwidth_reaches_nine_tenths_of_nyquist() {
        let nyquist = 48_000.0;
        let mut at_fraction = upscale_facts();
        at_fraction.bandwidth_hz = Some(UPSCALE_MAX_BANDWIDTH_FRACTION_OF_NYQUIST * nyquist);
        assert!(!kinds(&ready(&at_fraction)).contains(&"PossibleUpscale"));

        // A genuine 96 kHz master with content near Nyquist is the case the
        // fraction guard exists for.
        let mut genuine = upscale_facts();
        genuine.bandwidth_hz = Some(44_800.0);
        genuine.dead_zone_share = Some(0.0);
        assert!(!kinds(&ready(&genuine)).contains(&"PossibleUpscale"));
    }

    #[test]
    fn upscale_sample_rate_boundary_is_above_48khz() {
        let mut at_48 = upscale_facts();
        at_48.sample_rate = 48_000;
        at_48.bandwidth_hz = Some(21_800.0);
        assert!(!kinds(&ready(&at_48)).contains(&"PossibleUpscale"));

        let mut at_88_2 = upscale_facts();
        at_88_2.sample_rate = 88_200;
        assert!(kinds(&ready(&at_88_2)).contains(&"PossibleUpscale"));
    }

    #[test]
    fn upscale_dead_zone_boundary_is_at_or_above() {
        let mut sparse = upscale_facts();
        sparse.dead_zone_share = Some(0.69);
        assert!(!kinds(&ready(&sparse)).contains(&"PossibleUpscale"));

        let mut at_limit = upscale_facts();
        at_limit.dead_zone_share = Some(UPSCALE_MIN_DEAD_ZONE_SHARE);
        assert!(kinds(&ready(&at_limit)).contains(&"PossibleUpscale"));
    }

    #[test]
    fn upscale_never_fires_for_a_lossy_codec_or_a_missing_measurement() {
        let mut lossy = upscale_facts();
        lossy.codec = AudioCodec::Vorbis;
        assert!(!kinds(&ready(&lossy)).contains(&"PossibleUpscale"));

        let mut no_bandwidth = upscale_facts();
        no_bandwidth.bandwidth_hz = None;
        assert!(!kinds(&ready(&no_bandwidth)).contains(&"PossibleUpscale"));

        let mut no_dead_zone = upscale_facts();
        no_dead_zone.dead_zone_share = None;
        assert!(!kinds(&ready(&no_dead_zone)).contains(&"PossibleUpscale"));
    }

    // --- PossibleInflatedBitDepth ---

    #[test]
    fn inflated_fires_for_declared_above_16_and_effective_at_or_below() {
        let mut facts = fullband_facts();
        facts.bit_depth = Some(24);
        facts.effective_bit_depth = Some(16);
        assert_eq!(kinds(&ready(&facts)), ["PossibleInflatedBitDepth"]);
        match &findings(&ready(&facts))[0] {
            Finding::PossibleInflatedBitDepth {
                declared_bits,
                effective_bits,
            } => {
                assert_eq!(*declared_bits, 24);
                assert_eq!(*effective_bits, 16);
            }
            other => panic!("expected PossibleInflatedBitDepth, got {other:?}"),
        }
    }

    #[test]
    fn inflated_boundary_declared_must_exceed_16() {
        let mut at_16 = fullband_facts();
        at_16.bit_depth = Some(16);
        at_16.effective_bit_depth = Some(14);
        assert!(findings(&ready(&at_16)).is_empty());

        let mut at_17 = fullband_facts();
        at_17.bit_depth = Some(17);
        at_17.effective_bit_depth = Some(16);
        assert_eq!(kinds(&ready(&at_17)), ["PossibleInflatedBitDepth"]);
    }

    #[test]
    fn inflated_boundary_effective_must_be_at_or_below_16() {
        let mut at_17 = fullband_facts();
        at_17.bit_depth = Some(24);
        at_17.effective_bit_depth = Some(17);
        assert!(findings(&ready(&at_17)).is_empty());

        let mut at_16 = fullband_facts();
        at_16.bit_depth = Some(24);
        at_16.effective_bit_depth = Some(16);
        assert!(kinds(&ready(&at_16)).contains(&"PossibleInflatedBitDepth"));
    }

    #[test]
    fn inflated_needs_both_depths_and_a_lossless_codec() {
        let mut no_declared = fullband_facts();
        no_declared.bit_depth = None;
        no_declared.effective_bit_depth = Some(16);
        assert!(findings(&ready(&no_declared)).is_empty());

        let mut no_effective = fullband_facts();
        no_effective.bit_depth = Some(24);
        no_effective.effective_bit_depth = None;
        assert!(findings(&ready(&no_effective)).is_empty());

        let mut lossy = fullband_facts();
        lossy.codec = AudioCodec::Aac;
        lossy.bit_depth = Some(24);
        lossy.effective_bit_depth = Some(16);
        assert!(findings(&ready(&lossy)).is_empty());
    }

    // --- Unreadable and status handling ---

    #[test]
    fn failed_rows_report_the_stored_error() {
        let input = failed(Some("decode failed: unsupported header"));
        assert_eq!(kinds(&input), ["Unreadable"]);
        assert_eq!(
            finding_sentence(&findings(&input)[0], 0),
            "Could not analyze this file. decode failed: unsupported header"
        );
    }

    #[test]
    fn failed_rows_without_an_error_report_unknown_error() {
        let input = failed(None);
        assert_eq!(kinds(&input), ["Unreadable"]);
        assert_eq!(
            finding_sentence(&findings(&input)[0], 0),
            "Could not analyze this file. Unknown error"
        );
    }

    #[test]
    fn failed_rows_ignore_facts_and_yield_only_unreadable() {
        let facts = transcode_facts();
        let input = FindingInput {
            status: FidelityStatus::Failed,
            facts: Some(&facts),
            error: Some("probe failed: unknown"),
        };
        assert_eq!(kinds(&input), ["Unreadable"]);
    }

    #[test]
    fn ready_and_silent_never_return_unreadable() {
        for input in [
            ready(&fullband_facts()),
            silent(&silent_facts()),
            FindingInput {
                status: FidelityStatus::Ready,
                facts: None,
                error: Some("not a failure"),
            },
            FindingInput {
                status: FidelityStatus::Silent,
                facts: None,
                error: Some("not a failure"),
            },
        ] {
            assert!(!kinds(&input).contains(&"Unreadable"));
        }
    }

    #[test]
    fn facts_absent_fires_no_rule_for_ready_or_silent() {
        for input in [
            FindingInput {
                status: FidelityStatus::Ready,
                facts: None,
                error: None,
            },
            FindingInput {
                status: FidelityStatus::Silent,
                facts: None,
                error: None,
            },
        ] {
            assert!(findings(&input).is_empty());
            assert_eq!(finding_mask(&input), 0);
        }
    }

    #[test]
    fn a_clean_silent_row_invents_no_number_and_fires_nothing() {
        let facts = silent_facts();
        assert!(findings(&silent(&facts)).is_empty());
        assert_eq!(finding_mask(&silent(&facts)), 0);
    }

    // --- Mask invariant ---

    #[test]
    fn mask_bits_are_assigned_in_spec_order() {
        let facts = fullband_facts();
        for (finding, bit) in [
            (
                Finding::Clipped {
                    samples: 1,
                    runs: 1,
                },
                1 << 0,
            ),
            (Finding::IntegrityMismatch, 1 << 1),
            (
                Finding::Truncated {
                    decoded_frames: 1,
                    expected_frames: 2,
                },
                1 << 2,
            ),
            (
                Finding::PossibleTranscode {
                    cutoff_hz: 16_900.0,
                    edge_db_per_octave: 120.0,
                },
                1 << 3,
            ),
            (
                Finding::PossibleUpscale {
                    bandwidth_hz: 21_800.0,
                    sample_rate: 96_000,
                },
                1 << 4,
            ),
            (
                Finding::PossibleInflatedBitDepth {
                    declared_bits: 24,
                    effective_bits: 16,
                },
                1 << 5,
            ),
            (
                Finding::Unreadable {
                    reason: "x".to_owned(),
                },
                1 << 6,
            ),
        ] {
            assert_eq!(finding.mask_bit(), bit, "bit for {}", finding.kind());
            let _ = &facts; // facts stay unused; the mapping is per variant
        }
    }

    #[test]
    fn mask_equals_the_or_of_the_findings_for_every_status() {
        // Facts firing Clipped + IntegrityMismatch + Truncated +
        // PossibleTranscode + PossibleInflatedBitDepth at once.
        let mut stacked = transcode_facts();
        stacked.bit_depth = Some(24);
        stacked.effective_bit_depth = Some(16);
        stacked.clipped_samples = 412;
        stacked.clipped_runs = 7;
        stacked.integrity = IntegrityOutcome::Mismatch;
        stacked.expected_frames = Some(2_205_000);
        stacked.decoded_frames = 2_182_950;

        // Upscale fires on its own facts shape.
        let upscale = upscale_facts();
        // Failed fires Unreadable alone.
        let failure = failed(Some("boom"));

        for input in [
            ready(&fullband_facts()),
            silent(&silent_facts()),
            ready(&stacked),
            silent(&stacked),
            ready(&upscale),
            failure,
            FindingInput {
                status: FidelityStatus::Ready,
                facts: None,
                error: None,
            },
        ] {
            let expected = findings(&input)
                .iter()
                .fold(0_u64, |mask, finding| mask | finding.mask_bit());
            assert_eq!(finding_mask(&input), expected, "input {:?}", input.status);
        }
        assert_eq!(finding_mask(&ready(&stacked)), 0b010_1111);
        assert_eq!(finding_mask(&ready(&upscale)), 1 << 4);
        assert_eq!(finding_mask(&failure), 1 << 6);
    }

    // --- Exact sentences ---

    #[test]
    fn sentences_match_the_spec_copy_exactly() {
        let sample_rate = 44_100;
        let cases: [(Finding, String); 8] = [
            (
                Finding::Clipped {
                    samples: 412,
                    runs: 7,
                },
                "Clipped: 412 samples in 7 runs.".to_owned(),
            ),
            (
                Finding::IntegrityMismatch,
                "FLAC checksum mismatch. The audio does not match the checksum the encoder wrote."
                    .to_owned(),
            ),
            (
                Finding::Truncated {
                    decoded_frames: 9_746_100,
                    expected_frames: 10_678_200,
                },
                "Decoded 3:41 of a 4:02 file.".to_owned(),
            ),
            (
                Finding::PossibleTranscode {
                    cutoff_hz: 16_900.0,
                    edge_db_per_octave: 120.0,
                },
                "Possible transcode: the spectrum stops near 16.9 kHz.".to_owned(),
            ),
            (
                Finding::PossibleUpscale {
                    bandwidth_hz: 21_800.0,
                    sample_rate: 96_000,
                },
                "Possible upscale: little content above 21.8 kHz in a 96 kHz file.".to_owned(),
            ),
            (
                Finding::PossibleInflatedBitDepth {
                    declared_bits: 24,
                    effective_bits: 16,
                },
                "Possible inflated bit depth: 24-bit container using about 16 bits.".to_owned(),
            ),
            (
                Finding::Unreadable {
                    reason: "probe failed: unknown".to_owned(),
                },
                "Could not analyze this file. probe failed: unknown".to_owned(),
            ),
            (
                Finding::Unreadable {
                    reason: UNKNOWN_ERROR_REASON.to_owned(),
                },
                "Could not analyze this file. Unknown error".to_owned(),
            ),
        ];
        for (finding, expected) in cases {
            assert_eq!(
                finding_sentence(&finding, sample_rate),
                expected,
                "sentence for {}",
                finding.kind()
            );
        }
    }

    #[test]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )] // a test constant: 221.9 s * 44.1 kHz truncates to the intended count
    fn durations_truncate_the_sub_second_remainder() {
        // 221.9 s reads 3:41, not 3:42.
        assert_eq!(
            finding_sentence(
                &Finding::Truncated {
                    decoded_frames: (221.9 * 44_100.0) as u64,
                    expected_frames: 10_678_200,
                },
                44_100
            ),
            "Decoded 3:41 of a 4:02 file."
        );
    }

    // --- Analysis version ---

    #[test]
    fn analysis_version_stays_at_1_until_ticket_04() {
        assert_eq!(FIDELITY_ANALYSIS_VERSION, 1);
    }
}
