//! Fidelity Passport application code: the analysis version, the finding
//! rules, and the mask.
//!
//! [`Finding`] is the pure evidence contract, and the rules here are PURE
//! and side-effect-free: they read a [`FindingInput`] and return
//! [`Finding`]s, nothing else — no display wording, which lives in the
//! frontend's i18n layer. The pass (ticket 04) wires them into the stored
//! row; nothing in this module touches the store, the pass, the views, or
//! the frontend.
//!
//! Findings are evidence, never a grade. Every provenance finding is named
//! `Possible`, carries no probability, and never calls a file `fake`. The
//! only clean result is `No flags found` at the display layer; no rule here
//! ever produces praise for a clean file.

use riff_persistence::fidelity::{
    DeepFidelityOutcome, FidelityFacts, FidelityStatus, IntegrityOutcome, ResampleFingerprint,
};

/// The analysis version stamped on every Fidelity Passport row this build
/// produces. A stored row at another version is treated as unanalyzed; bump
/// this whenever a measurement rule, a finding rule, or a threshold changes.
pub const FIDELITY_ANALYSIS_VERSION: u32 = 3;

/// The version stamped on every stored deep verification outcome. A stored
/// deep outcome at another version is treated as stale and re-scanned by the
/// next deep phase; bump this when the deep mapping or choon's own version
/// changes.
pub const DEEP_FIDELITY_VERSION: u32 = 1;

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
/// carries content to Nyquist (22.05 kHz). The cutoff is the version-3
/// peak-relative −65 dB cutoff (`FidelityFacts::cutoff_hz`), not the
/// −60 dB average-spectrum bandwidth.
pub const TRANSCODE_CUTOFF_HZ: f64 = 19_500.0;

/// Upper edge of the 19.5–20.7 kHz ambiguity band: a genuine 20 kHz brickwall
/// and a 320 kbps MP3 are not reliably distinguishable there, so a cutoff in
/// this band produces `PossibleNarrowBand`, never `PossibleTranscode`.
pub const NARROW_BAND_AMBIGUITY_TOP_HZ: f64 = 20_700.0;

/// Below this cutoff a spectrum is "narrowed" enough to be reviewed as
/// `PossibleNarrowBand` when it does not meet the steep-and-stable transcode
/// conditions. A genuine narrow-band recording below [`NARROW_BAND_FLOOR_HZ`]
/// is abstained from instead.
pub const NARROW_BAND_FLOOR_HZ: f64 = 8_000.0;

/// Minimum share of non-silent frames whose highest hot bin falls in the modal
/// 0.5 kHz bucket for `PossibleTranscode`: a steady cutoff across frames is
/// encoder evidence. At or above fires. Calibration: the corpus transcodes
/// that show a cutoff measure 0.80–0.97 (MP3 128 is the lowest); the genuine
/// dark-acoustic master, whose gentle roll-off would otherwise look like a
/// wall, measures 0.34.
pub const TRANSCODE_MIN_STABILITY_SHARE: f64 = 0.75;

/// Minimum dead-zone share for `PossibleNarrowBand`'s
/// `NarrowedWithoutStableSteepWall` reason below [`TRANSCODE_CUTOFF_HZ`]: a
/// spectrum that is actually narrowed has a dead zone above its cutoff; a
/// gentle roll-off (the dark acoustic master, 0.0) is not narrowing. The
/// ambiguity band fires regardless of this share.
pub const NARROW_BAND_MIN_DEAD_ZONE_SHARE: f64 = 0.50;

/// Maximum P10–P90 spread, in kHz, of the per-frame highest hot bin for
/// `PossibleTranscode`: an encoder lowpass does not wander. At or below is
/// steady enough; a spread above it fails the stability test.
pub const TRANSCODE_MAX_SPREAD_KHZ: f64 = 1.0;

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

/// Minimum spectral-hole density for the transcode rule's conservative
/// alternate route: a strong hole signature in 4–16 kHz substitutes for the
/// steep-edge requirement while the rule still requires a lossless codec, a
/// sample rate at or above [`TRANSCODE_MIN_SAMPLE_RATE_HZ`], a cutoff below
/// [`TRANSCODE_CUTOFF_HZ`], a dead-zone share at or above
/// [`TRANSCODE_MIN_DEAD_ZONE_SHARE`], and a steady cutoff. It never emits a
/// separate Finding and never overrides the abstention floor. Calibration
/// gap: all 27 corpus fixtures measure 0.0, so this route is not exercised
/// by the corpus; the candidate stays conservative pending real/positive
/// samples (ticket 01 gap).
pub const TRANSCODE_MIN_HOLE_DENSITY: f64 = 0.50;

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

/// The lower dead-zone share the upscale rule accepts when the resampling
/// fingerprint matches (the cutoff sits at 1/2 or 1/4 of the sample rate):
/// the fingerprint is additional evidence inside the same spectrum family,
/// never a separate finding.
pub const UPSCALE_FINGERPRINT_MIN_DEAD_ZONE_SHARE: f64 = UPSCALE_MIN_DEAD_ZONE_SHARE - 0.20;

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
/// when the row carries them, the stored failure reason for failed rows, and
/// the stored deep verification outcome when one has run.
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
    /// The stored deep verification outcome, when one has run for the row.
    /// The deep rules derive from it after the spectrum rules.
    pub deep_outcome: Option<DeepFidelityOutcome>,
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
    /// steepness and a dead zone above it, or the deep verification scan
    /// found evidence of lossy encoding.
    ///
    /// A Track yields at most one `PossibleTranscode`; when both the spectrum
    /// rule and the deep scan fire, the single finding records both sources.
    /// `cutoff_hz` and `edge_db_per_octave` are present only when the spectrum
    /// rule produced them.
    PossibleTranscode {
        /// Which evidence sources fired this finding.
        sources: TranscodeSource,
        /// The measured frequency the spectrum stops at, `Some` only when the
        /// spectrum rule produced it.
        cutoff_hz: Option<f64>,
        /// The measured -20 dB to -60 dB edge steepness, `Some` only when the
        /// spectrum rule produced it.
        edge_db_per_octave: Option<f64>,
    },
    /// The deep verification found evidence that part of the audio came from
    /// a lossy source (mixed lossy and lossless content).
    PossibleMixedSources,
    /// The spectrum is narrowed but not proven to be a steep, stable encoder
    /// wall: either the cutoff sits in the 19.5–20.7 kHz ambiguity band, or it
    /// is below the transcode cutoff without a steep-and-stable wall.
    PossibleNarrowBand {
        /// The measured peak-relative cutoff.
        cutoff_hz: f64,
        /// Which narrowing evidence fired.
        reason: NarrowBandReason,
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

/// Which evidence source fired a `PossibleTranscode` finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscodeSource {
    /// The spectrum rule only.
    Spectrum,
    /// The deep verification scan only.
    Deep,
    /// Both the spectrum rule and the deep verification scan.
    SpectrumAndDeep,
}

impl TranscodeSource {
    /// Whether the spectrum rule contributed.
    #[must_use]
    pub fn includes_spectrum(self) -> bool {
        matches!(self, Self::Spectrum | Self::SpectrumAndDeep)
    }

    /// Whether the deep verification scan contributed.
    #[must_use]
    pub fn includes_deep(self) -> bool {
        matches!(self, Self::Deep | Self::SpectrumAndDeep)
    }
}

/// Why a `PossibleNarrowBand` finding fired.
/// Why a `PossibleNarrowBand` finding fired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NarrowBandReason {
    /// The cutoff sits inside the 19.5–20.7 kHz ambiguity band.
    AmbiguityBand,
    /// The spectrum is narrowed below the transcode cutoff without a steep,
    /// stable encoder wall.
    NarrowedWithoutStableSteepWall,
}

/// The abstention verdict for a lossless Track whose spectrum stops below the
/// narrow-band floor: the report derives a plain note from the facts, never a
/// Finding and never a mask bit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Abstention {
    /// The measured bandwidth is below the narrow-band floor, so the report
    /// says nothing was decided rather than guessing.
    NarrowBand {
        /// The measured bandwidth that caused abstention.
        bandwidth_hz: f64,
    },
}

impl Finding {
    /// The stable kind name used by the Gate 0 labels and records; the
    /// display wording lives in the frontend's i18n layer.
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
            Self::PossibleNarrowBand { .. } => "PossibleNarrowBand",
            Self::PossibleMixedSources => "PossibleMixedSources",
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
            Self::PossibleNarrowBand { .. } => 1 << 7,
            Self::PossibleMixedSources => 1 << 8,
        }
    }
}

/// The bits that make a Fidelity Passport carry a **provenance** finding: the
/// `Possible` kinds that doubt the audio's lossless content rather than
/// describe a measurement of it.
///
/// Bit 3 `PossibleTranscode` (spectrum and/or deep), 4 `PossibleUpscale`, 5
/// `PossibleInflatedBitDepth`, 7 `PossibleNarrowBand`, 8
/// `PossibleMixedSources`.
/// The direct measurements (bit 0 `Clipped`, 1 `IntegrityMismatch`, 2
/// `Truncated`) and bit 6 `Unreadable` are deliberately **not** in it: a
/// clipped or truncated lossless file is still lossless content, and
/// `Unreadable` never reaches a Ready/Silent row.
///
/// The one reader is the store rule compiler's Content lossless leaf, which
/// asks the stored mask for the absence of every bit here; a new provenance
/// finding kind adds its bit in this one place.
pub const PROVENANCE_FINDING_BITS: u64 = (1 << 3) | (1 << 4) | (1 << 5) | (1 << 7) | (1 << 8);

/// The mask bit for each finding kind: bit 0 `Clipped`, 1
/// `IntegrityMismatch`, 2 `Truncated`, 3 `PossibleTranscode`, 4
/// `PossibleUpscale`, 5 `PossibleInflatedBitDepth`, 6 `Unreadable`, 7
/// `PossibleNarrowBand`, 8 `PossibleMixedSources`; higher bits stay unused.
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
/// facts, then the deep verification rules to the stored deep outcome; with
/// no facts, or with facts that carry no evidence, nothing fires. A missing
/// cutoff produces no finding — and no praise.
///
/// A Track yields at most one [`Finding::PossibleTranscode`]: when the
/// spectrum rule and the deep scan both fire, the single finding records
/// both sources and the spectrum's measurements. `PossibleMixedSources`
/// (bit 8) comes only from the deep scan. `PossiblyLossy`, `Inconclusive`,
/// and a clean `Consistent` deep outcome add no Finding.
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
    let mut spectrum_transcode = false;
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
    if let Some(spectrum_finding) = narrow_band_evidence(facts) {
        match spectrum_finding {
            SpectrumEvidence::Transcode {
                cutoff_hz,
                edge_db_per_octave,
            } => {
                spectrum_transcode = true;
                out.push(Finding::PossibleTranscode {
                    sources: TranscodeSource::Spectrum,
                    cutoff_hz: Some(cutoff_hz),
                    edge_db_per_octave,
                });
            }
            SpectrumEvidence::NarrowBand { cutoff_hz, reason } => {
                out.push(Finding::PossibleNarrowBand { cutoff_hz, reason });
            }
        }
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
    // The deep verification rules run after the spectrum rules: a deep
    // `LikelyTranscode` merges into the existing spectrum transcode finding
    // (recording both sources) or adds a deep-only one, and `MixedSources`
    // adds `PossibleMixedSources`. `PossiblyLossy`, `Inconclusive`, and a
    // clean `Consistent` outcome add no Finding.
    match input.deep_outcome {
        Some(DeepFidelityOutcome::LikelyTranscode) => {
            if spectrum_transcode {
                if let Some(Finding::PossibleTranscode { sources, .. }) = out
                    .iter_mut()
                    .find(|finding| matches!(finding, Finding::PossibleTranscode { .. }))
                {
                    *sources = TranscodeSource::SpectrumAndDeep;
                }
            } else {
                out.push(Finding::PossibleTranscode {
                    sources: TranscodeSource::Deep,
                    cutoff_hz: None,
                    edge_db_per_octave: None,
                });
            }
        }
        Some(DeepFidelityOutcome::MixedSources) => {
            out.push(Finding::PossibleMixedSources);
        }
        Some(
            DeepFidelityOutcome::PossiblyLossy
            | DeepFidelityOutcome::Inconclusive
            | DeepFidelityOutcome::Consistent,
        )
        | None => {}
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

/// The spectrum-family evidence: a transcode when a lossless codec at or
/// above [`TRANSCODE_MIN_SAMPLE_RATE_HZ`] has a peak-relative cutoff below
/// [`TRANSCODE_CUTOFF_HZ`] with a steep edge (at or above
/// [`TRANSCODE_MIN_EDGE_DB_PER_OCTAVE`]) or a strong spectral-hole signature
/// (at or above [`TRANSCODE_MIN_HOLE_DENSITY`]), a dead-zone share at or
/// above [`TRANSCODE_MIN_DEAD_ZONE_SHARE`], and a steady per-frame cutoff
/// (stability share at or above [`TRANSCODE_MIN_STABILITY_SHARE`] and spread
/// at or below [`TRANSCODE_MAX_SPREAD_KHZ`]); otherwise a narrow-band reading
/// when the cutoff is in the ambiguity band or is narrowed below the cutoff
/// without a steep, stable wall. A missing cutoff is no evidence. A spectrum
/// below [`NARROW_BAND_FLOOR_HZ`] abstains and yields nothing.
fn narrow_band_evidence(facts: &FidelityFacts) -> Option<SpectrumEvidence> {
    if !facts.codec.is_lossless() || facts.sample_rate < TRANSCODE_MIN_SAMPLE_RATE_HZ {
        return None;
    }
    let cutoff_hz = facts.cutoff_hz?;
    if cutoff_hz < NARROW_BAND_FLOOR_HZ {
        return None;
    }
    if (TRANSCODE_CUTOFF_HZ..=NARROW_BAND_AMBIGUITY_TOP_HZ).contains(&cutoff_hz) {
        return Some(SpectrumEvidence::NarrowBand {
            cutoff_hz,
            reason: NarrowBandReason::AmbiguityBand,
        });
    }
    if cutoff_hz >= TRANSCODE_CUTOFF_HZ {
        return None;
    }
    let steep = facts
        .edge_db_per_octave
        .is_some_and(|edge| edge >= TRANSCODE_MIN_EDGE_DB_PER_OCTAVE);
    let holes = facts
        .spectral_hole_density
        .is_some_and(|density| density >= TRANSCODE_MIN_HOLE_DENSITY);
    let dead = facts
        .dead_zone_share
        .is_some_and(|share| share >= TRANSCODE_MIN_DEAD_ZONE_SHARE);
    let steady = facts
        .cutoff_stability_share
        .is_some_and(|share| share >= TRANSCODE_MIN_STABILITY_SHARE)
        && facts
            .cutoff_spread_khz
            .is_some_and(|spread| spread <= TRANSCODE_MAX_SPREAD_KHZ);
    if (steep || holes) && dead && steady {
        Some(SpectrumEvidence::Transcode {
            cutoff_hz,
            edge_db_per_octave: facts.edge_db_per_octave,
        })
    } else if facts
        .dead_zone_share
        .is_some_and(|share| share >= NARROW_BAND_MIN_DEAD_ZONE_SHARE)
    {
        Some(SpectrumEvidence::NarrowBand {
            cutoff_hz,
            reason: NarrowBandReason::NarrowedWithoutStableSteepWall,
        })
    } else {
        None
    }
}

/// What the spectrum-family rule fired: a transcode with its measured
/// cutoff and edge, or a narrow-band reading with its reason.
enum SpectrumEvidence {
    /// A steep (or hole-signature), stable, dead-zone-walled cutoff below the
    /// transcode threshold. The edge is `None` when the hole route fired
    /// without a steep measured edge.
    Transcode {
        cutoff_hz: f64,
        edge_db_per_octave: Option<f64>,
    },
    /// A narrowed spectrum: the ambiguity band or narrowing without a steep,
    /// stable wall.
    NarrowBand {
        cutoff_hz: f64,
        reason: NarrowBandReason,
    },
}

/// The abstention verdict: a lossless Track at or above the transcode minimum
/// sample rate whose measured bandwidth is below the narrow-band floor. The
/// report derives a plain note from this, never a Finding and never a mask bit.
#[must_use]
pub fn abstention(input: &FindingInput<'_>) -> Option<Abstention> {
    if input.status == FidelityStatus::Failed {
        return None;
    }
    let facts = input.facts?;
    if !facts.codec.is_lossless() || facts.sample_rate < TRANSCODE_MIN_SAMPLE_RATE_HZ {
        return None;
    }
    let bandwidth_hz = facts.bandwidth_hz?;
    (bandwidth_hz < NARROW_BAND_FLOOR_HZ).then_some(Abstention::NarrowBand { bandwidth_hz })
}

/// The upscale evidence: a lossless codec above 48 kHz whose measured
/// bandwidth fits at or below [`UPSCALE_MAX_BANDWIDTH_HZ`] and strictly
/// below [`UPSCALE_MAX_BANDWIDTH_FRACTION_OF_NYQUIST`] of Nyquist, with a
/// dead-zone share at or above [`UPSCALE_MIN_DEAD_ZONE_SHARE`]. A missing
/// measurement, real ultrasonic content, or a lossy codec is no evidence.
/// The resampling fingerprint adds evidence within the same spectrum family:
/// a cutoff at 1/2 or 1/4 of the sample rate raises the dead-zone share the
/// rule needs; it is never a separate Finding or an independent cross-check.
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
    let fingerprint_matches = matches!(
        facts.resample_fingerprint,
        Some(ResampleFingerprint::HalfSampleRate | ResampleFingerprint::QuarterSampleRate)
    );
    let required = if fingerprint_matches {
        UPSCALE_FINGERPRINT_MIN_DEAD_ZONE_SHARE
    } else {
        UPSCALE_MIN_DEAD_ZONE_SHARE
    };
    if dead_zone_share < required {
        return None;
    }
    Some(bandwidth_hz)
}

#[cfg(test)]
mod tests {
    use super::*;
    use riff_persistence::fidelity::{AudioCodec, ResampleFingerprint};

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
            cutoff_hz: Some(22_050.0),
            cutoff_stability_share: Some(0.95),
            cutoff_spread_khz: Some(0.4),
            spectral_hole_density: Some(0.0),
            resample_fingerprint: None,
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
            cutoff_hz: None,
            cutoff_stability_share: None,
            cutoff_spread_khz: None,
            spectral_hole_density: None,
            resample_fingerprint: None,
            effective_bit_depth: None,
            ..fullband_facts()
        }
    }

    fn ready(facts: &FidelityFacts) -> FindingInput<'_> {
        FindingInput {
            status: FidelityStatus::Ready,
            facts: Some(facts),
            error: None,
            deep_outcome: None,
        }
    }

    fn silent(facts: &FidelityFacts) -> FindingInput<'_> {
        FindingInput {
            status: FidelityStatus::Silent,
            facts: Some(facts),
            error: None,
            deep_outcome: None,
        }
    }

    fn failed(error: Option<&str>) -> FindingInput<'_> {
        FindingInput {
            status: FidelityStatus::Failed,
            facts: None,
            error,
            deep_outcome: None,
        }
    }

    /// A `Ready` input carrying a stored deep outcome.
    fn ready_with_deep(
        facts: &FidelityFacts,
        deep_outcome: DeepFidelityOutcome,
    ) -> FindingInput<'_> {
        FindingInput {
            status: FidelityStatus::Ready,
            facts: Some(facts),
            error: None,
            deep_outcome: Some(deep_outcome),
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
        assert_eq!(
            findings(&ready(&facts)),
            [] as [crate::app::fidelity::Finding; 0]
        );
    }

    #[test]
    fn clipped_never_fires_for_a_lossy_codec() {
        let mut facts = fullband_facts();
        facts.codec = AudioCodec::Mp3;
        facts.clipped_samples = 412;
        facts.clipped_runs = 7;
        assert_eq!(
            findings(&ready(&facts)),
            [] as [crate::app::fidelity::Finding; 0]
        );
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
        assert_eq!(
            findings(&ready(&facts)),
            [] as [crate::app::fidelity::Finding; 0]
        );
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
        assert_eq!(
            findings(&ready(&facts)),
            [] as [crate::app::fidelity::Finding; 0]
        );
    }

    #[test]
    fn truncated_needs_the_one_percent_tolerance() {
        // 22_050 frames is exactly 0.5 s but 0.5 percent of 4_410_000:
        // under the share bar, no finding.
        let mut facts = fullband_facts();
        facts.expected_frames = Some(4_410_000);
        facts.decoded_frames = 4_387_950;
        assert_eq!(
            findings(&ready(&facts)),
            [] as [crate::app::fidelity::Finding; 0]
        );
    }

    #[test]
    fn truncated_needs_a_shortfall() {
        let mut facts = fullband_facts();
        facts.decoded_frames = facts.expected_frames.expect("declared");
        assert_eq!(
            findings(&ready(&facts)),
            [] as [crate::app::fidelity::Finding; 0]
        );
    }

    #[test]
    fn truncated_needs_an_expected_frame_count() {
        // A silent row's facts carry no expected count: nothing to compare,
        // nothing invented.
        let mut facts = silent_facts();
        facts.integrity = IntegrityOutcome::Verified;
        assert_eq!(
            findings(&silent(&facts)),
            [] as [crate::app::fidelity::Finding; 0]
        );
    }

    // --- PossibleTranscode ---

    /// Sharp full-band-less facts shaped like a lossy encoder lowpass.
    fn transcode_facts() -> FidelityFacts {
        transcode_facts_with(16_900.0)
    }

    /// Sharp facts with an explicit peak-relative cutoff.
    fn transcode_facts_with(cutoff_hz: f64) -> FidelityFacts {
        let mut facts = fullband_facts();
        facts.bandwidth_hz = Some(16_900.0);
        facts.edge_db_per_octave = Some(120.0);
        facts.dead_zone_share = Some(0.97);
        facts.cutoff_hz = Some(cutoff_hz);
        facts.cutoff_stability_share = Some(0.97);
        facts.cutoff_spread_khz = Some(0.3);
        facts
    }

    #[test]
    fn transcode_fires_below_the_calibrated_cutoff_with_all_evidence() {
        assert_eq!(kinds(&ready(&transcode_facts())), ["PossibleTranscode"]);
        match &findings(&ready(&transcode_facts()))[0] {
            Finding::PossibleTranscode {
                sources,
                cutoff_hz,
                edge_db_per_octave,
            } => {
                assert_eq!(*sources, TranscodeSource::Spectrum);
                assert!((cutoff_hz.unwrap() - 16_900.0).abs() < f64::EPSILON);
                assert!((edge_db_per_octave.unwrap() - 120.0).abs() < f64::EPSILON);
            }
            other => panic!("expected PossibleTranscode, got {other:?}"),
        }
    }

    #[test]
    fn transcode_never_fires_at_or_above_the_cutoff() {
        for cutoff in [TRANSCODE_CUTOFF_HZ, 20_000.0, 20_700.0, 22_050.0] {
            let mut facts = transcode_facts();
            facts.cutoff_hz = Some(cutoff);
            assert!(
                !kinds(&ready(&facts)).contains(&"PossibleTranscode"),
                "cutoff {cutoff} must stay outside the rule"
            );
        }
    }

    #[test]
    fn transcode_cutoff_boundary_is_strictly_below() {
        let mut below = transcode_facts();
        below.cutoff_hz = Some(TRANSCODE_CUTOFF_HZ - 1.0);
        assert_eq!(kinds(&ready(&below)), ["PossibleTranscode"]);

        let mut at = transcode_facts();
        at.cutoff_hz = Some(TRANSCODE_CUTOFF_HZ);
        assert_eq!(
            kinds(&ready(&at)),
            ["PossibleNarrowBand"],
            "the 19.5 kHz boundary belongs to the ambiguity band"
        );
    }

    #[test]
    fn transcode_needs_a_stable_cutoff() {
        for share in [TRANSCODE_MIN_STABILITY_SHARE, 0.95, 1.0] {
            let mut facts = transcode_facts();
            facts.cutoff_stability_share = Some(share);
            assert!(
                kinds(&ready(&facts)).contains(&"PossibleTranscode"),
                "stability {share} must fire"
            );
        }
        let mut unstable = transcode_facts();
        unstable.cutoff_stability_share = Some(0.74);
        assert_eq!(kinds(&ready(&unstable)), ["PossibleNarrowBand"]);

        let mut missing = transcode_facts();
        missing.cutoff_stability_share = None;
        assert_eq!(kinds(&ready(&missing)), ["PossibleNarrowBand"]);
    }

    #[test]
    fn transcode_needs_a_tight_cutoff_spread() {
        for spread in [0.0, 0.5, TRANSCODE_MAX_SPREAD_KHZ] {
            let mut facts = transcode_facts();
            facts.cutoff_spread_khz = Some(spread);
            assert!(
                kinds(&ready(&facts)).contains(&"PossibleTranscode"),
                "spread {spread} must fire"
            );
        }
        let mut wide = transcode_facts();
        wide.cutoff_spread_khz = Some(1.01);
        assert_eq!(kinds(&ready(&wide)), ["PossibleNarrowBand"]);

        let mut missing = transcode_facts();
        missing.cutoff_spread_khz = None;
        assert_eq!(kinds(&ready(&missing)), ["PossibleNarrowBand"]);
    }

    #[test]
    fn transcode_never_fires_for_a_narrow_band_below_the_floor() {
        let mut facts = transcode_facts();
        facts.cutoff_hz = Some(NARROW_BAND_FLOOR_HZ - 1.0);
        assert_eq!(
            findings(&ready(&facts)),
            [] as [crate::app::fidelity::Finding; 0]
        );
    }

    #[test]
    fn transcode_never_reads_the_old_bandwidth_for_its_cutoff() {
        // The −60 dB average-spectrum bandwidth keeps its own meaning; a
        // full-band bandwidth with a low peak-relative cutoff is still narrowed.
        let mut facts = transcode_facts();
        facts.bandwidth_hz = Some(22_050.0);
        facts.cutoff_hz = Some(20_000.0);
        assert_eq!(kinds(&ready(&facts)), ["PossibleNarrowBand"]);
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
        low_rate.cutoff_hz = Some(16_000.0);
        assert!(!kinds(&ready(&low_rate)).contains(&"PossibleTranscode"));
        assert!(!kinds(&ready(&low_rate)).contains(&"PossibleNarrowBand"));

        let mut at_boundary = transcode_facts();
        at_boundary.sample_rate = TRANSCODE_MIN_SAMPLE_RATE_HZ;
        assert!(kinds(&ready(&at_boundary)).contains(&"PossibleTranscode"));
    }

    #[test]
    fn transcode_never_fires_for_a_lossy_codec() {
        let mut facts = transcode_facts();
        facts.codec = AudioCodec::Aac;
        assert!(!kinds(&ready(&facts)).contains(&"PossibleTranscode"));
        assert!(!kinds(&ready(&facts)).contains(&"PossibleNarrowBand"));
    }

    #[test]
    fn transcode_never_fires_on_a_missing_measurement() {
        for (field, value) in [
            ("cutoff", None),
            ("edge", None),
            ("dead_zone", None),
            ("stability", None),
            ("spread", None),
        ] {
            let mut facts = transcode_facts();
            match field {
                "cutoff" => facts.cutoff_hz = value,
                "edge" => facts.edge_db_per_octave = value,
                "dead_zone" => facts.dead_zone_share = value,
                "stability" => facts.cutoff_stability_share = value,
                _ => facts.cutoff_spread_khz = value,
            }
            assert!(
                !kinds(&ready(&facts)).contains(&"PossibleTranscode"),
                "a missing {field} is no evidence"
            );
        }
    }

    // --- Spectral-hole alternate route ---

    /// A strong hole signature with a gentle edge, a dead zone and a steady
    /// cutoff: the conservative alternate route to `PossibleTranscode`.
    fn hole_transcode_facts() -> FidelityFacts {
        let mut facts = transcode_facts();
        facts.edge_db_per_octave = Some(36.1);
        facts.spectral_hole_density = Some(TRANSCODE_MIN_HOLE_DENSITY);
        facts
    }

    #[test]
    fn holes_substitute_for_a_steep_edge_when_the_rest_is_steady() {
        let facts = hole_transcode_facts();
        assert_eq!(kinds(&ready(&facts)), ["PossibleTranscode"]);
        match &findings(&ready(&facts))[0] {
            Finding::PossibleTranscode {
                sources,
                cutoff_hz,
                edge_db_per_octave,
            } => {
                assert_eq!(*sources, TranscodeSource::Spectrum);
                assert!((cutoff_hz.unwrap() - 16_900.0).abs() < f64::EPSILON);
                assert!(
                    (edge_db_per_octave.unwrap() - 36.1).abs() < f64::EPSILON,
                    "the measured edge is carried even on the hole route"
                );
            }
            other => panic!("expected PossibleTranscode, got {other:?}"),
        }
        assert_eq!(finding_mask(&ready(&facts)), 1 << 3);
    }

    #[test]
    fn holes_substitute_for_a_missing_edge() {
        let mut facts = hole_transcode_facts();
        facts.edge_db_per_octave = None;
        assert_eq!(kinds(&ready(&facts)), ["PossibleTranscode"]);
        match &findings(&ready(&facts))[0] {
            Finding::PossibleTranscode {
                edge_db_per_octave, ..
            } => assert!(edge_db_per_octave.is_none()),
            other => panic!("expected PossibleTranscode, got {other:?}"),
        }
    }

    #[test]
    fn holes_below_the_threshold_leave_a_gentle_edge_as_narrow_band() {
        let mut facts = transcode_facts();
        facts.edge_db_per_octave = Some(36.1);
        facts.spectral_hole_density = Some(TRANSCODE_MIN_HOLE_DENSITY - 0.01);
        assert_eq!(kinds(&ready(&facts)), ["PossibleNarrowBand"]);
    }

    #[test]
    fn missing_holes_never_fire_the_substitute_route() {
        for density in [None, Some(0.0)] {
            let mut facts = transcode_facts();
            facts.edge_db_per_octave = Some(36.1);
            facts.spectral_hole_density = density;
            assert!(!kinds(&ready(&facts)).contains(&"PossibleTranscode"));
            assert_eq!(kinds(&ready(&facts)), ["PossibleNarrowBand"]);
        }
    }

    #[test]
    fn holes_never_override_the_abstention_floor() {
        let mut facts = hole_transcode_facts();
        facts.cutoff_hz = Some(NARROW_BAND_FLOOR_HZ - 1.0);
        facts.bandwidth_hz = Some(NARROW_BAND_FLOOR_HZ - 1.0);
        assert_eq!(
            findings(&ready(&facts)),
            [] as [crate::app::fidelity::Finding; 0]
        );
        assert_eq!(finding_mask(&ready(&facts)), 0);
        assert!(abstention(&ready(&facts)).is_some());
    }

    #[test]
    fn holes_still_need_dead_zone_stability_and_the_rate_floor() {
        let mut no_dead = hole_transcode_facts();
        no_dead.dead_zone_share = Some(0.0);
        assert!(!kinds(&ready(&no_dead)).contains(&"PossibleTranscode"));

        let mut no_stability = hole_transcode_facts();
        no_stability.cutoff_stability_share = Some(0.5);
        assert!(!kinds(&ready(&no_stability)).contains(&"PossibleTranscode"));

        let mut low_rate = hole_transcode_facts();
        low_rate.sample_rate = 32_000;
        assert!(!kinds(&ready(&low_rate)).contains(&"PossibleTranscode"));

        let mut lossy = hole_transcode_facts();
        lossy.codec = AudioCodec::Aac;
        assert!(!kinds(&ready(&lossy)).contains(&"PossibleTranscode"));
    }

    #[test]
    fn the_hole_route_keeps_mask_equal_to_the_or_of_the_findings() {
        let mut stacked = hole_transcode_facts();
        stacked.bit_depth = Some(24);
        stacked.effective_bit_depth = Some(16);
        stacked.clipped_samples = 412;
        stacked.clipped_runs = 7;
        stacked.integrity = IntegrityOutcome::Mismatch;
        for input in [ready(&hole_transcode_facts()), ready(&stacked)] {
            let expected = findings(&input)
                .iter()
                .fold(0_u64, |mask, finding| mask | finding.mask_bit());
            assert_eq!(finding_mask(&input), expected);
        }
    }

    // --- PossibleNarrowBand and abstention ---

    #[test]
    fn narrow_band_fires_inside_the_ambiguity_band() {
        for cutoff in [
            TRANSCODE_CUTOFF_HZ,
            19_600.0,
            20_000.0,
            NARROW_BAND_AMBIGUITY_TOP_HZ,
        ] {
            let mut facts = transcode_facts();
            facts.cutoff_hz = Some(cutoff);
            assert_eq!(
                kinds(&ready(&facts)),
                ["PossibleNarrowBand"],
                "cutoff {cutoff} is in the ambiguity band"
            );
            match &findings(&ready(&facts))[0] {
                Finding::PossibleNarrowBand { cutoff_hz, reason } => {
                    assert!((cutoff_hz - cutoff).abs() < f64::EPSILON);
                    assert_eq!(*reason, NarrowBandReason::AmbiguityBand);
                }
                other => panic!("expected PossibleNarrowBand, got {other:?}"),
            }
        }
    }

    #[test]
    fn narrow_band_stops_above_the_ambiguity_band() {
        let mut above = transcode_facts();
        above.cutoff_hz = Some(NARROW_BAND_AMBIGUITY_TOP_HZ + 1.0);
        assert_eq!(
            findings(&ready(&above)),
            [] as [crate::app::fidelity::Finding; 0]
        );
    }

    #[test]
    fn narrow_band_fires_for_narrowing_without_a_steep_stable_wall() {
        for mutate in [
            |facts: &mut FidelityFacts| facts.edge_db_per_octave = Some(36.1),
            |facts: &mut FidelityFacts| facts.cutoff_stability_share = Some(0.5),
            |facts: &mut FidelityFacts| facts.cutoff_spread_khz = Some(3.0),
            |facts: &mut FidelityFacts| facts.edge_db_per_octave = None,
            |facts: &mut FidelityFacts| facts.dead_zone_share = Some(0.6),
        ] {
            let mut facts = transcode_facts();
            mutate(&mut facts);
            assert_eq!(kinds(&ready(&facts)), ["PossibleNarrowBand"]);
            match &findings(&ready(&facts))[0] {
                Finding::PossibleNarrowBand { reason, .. } => {
                    assert_eq!(*reason, NarrowBandReason::NarrowedWithoutStableSteepWall);
                }
                other => panic!("expected PossibleNarrowBand, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_gentle_roll_off_without_a_dead_zone_is_not_narrowed_evidence() {
        // The genuine dark-acoustic master: a low cutoff with a gentle edge
        // and no dead zone above it. Narrowing needs a dead zone; a roll-off
        // is not a finding.
        let mut dark = transcode_facts();
        dark.cutoff_hz = Some(17_400.0);
        dark.edge_db_per_octave = Some(36.1);
        dark.dead_zone_share = Some(0.0);
        dark.cutoff_stability_share = Some(0.34);
        dark.cutoff_spread_khz = Some(1.97);
        assert_eq!(
            findings(&ready(&dark)),
            [] as [crate::app::fidelity::Finding; 0]
        );
        assert_eq!(finding_mask(&ready(&dark)), 0);
    }

    #[test]
    fn narrow_band_narrowed_boundary_dead_zone_is_at_or_above() {
        for share in [NARROW_BAND_MIN_DEAD_ZONE_SHARE, 0.6, 1.0] {
            let mut facts = transcode_facts();
            facts.edge_db_per_octave = Some(36.1);
            facts.dead_zone_share = Some(share);
            assert_eq!(
                kinds(&ready(&facts)),
                ["PossibleNarrowBand"],
                "dead-zone share {share} fires"
            );
        }
        let mut below = transcode_facts();
        below.edge_db_per_octave = Some(36.1);
        below.dead_zone_share = Some(NARROW_BAND_MIN_DEAD_ZONE_SHARE - 0.01);
        assert_eq!(
            findings(&ready(&below)),
            [] as [crate::app::fidelity::Finding; 0]
        );
    }

    #[test]
    fn narrow_band_ambiguity_fires_without_a_dead_zone() {
        // The genuine 20 kHz brickwall has no dead-zone share; the ambiguity
        // band still surfaces it as PossibleNarrowBand.
        let mut facts = transcode_facts();
        facts.cutoff_hz = Some(20_000.0);
        facts.dead_zone_share = None;
        facts.edge_db_per_octave = None;
        assert_eq!(kinds(&ready(&facts)), ["PossibleNarrowBand"]);
    }

    #[test]
    fn narrow_band_boundary_at_the_floor_is_still_a_finding() {
        let mut facts = transcode_facts();
        facts.cutoff_hz = Some(NARROW_BAND_FLOOR_HZ);
        facts.edge_db_per_octave = Some(20.0);
        facts.dead_zone_share = Some(0.9);
        facts.cutoff_stability_share = Some(0.5);
        facts.cutoff_spread_khz = Some(3.0);
        assert_eq!(kinds(&ready(&facts)), ["PossibleNarrowBand"]);

        // At the floor with a steep, stable wall it is transcode evidence.
        let mut steep = transcode_facts();
        steep.cutoff_hz = Some(NARROW_BAND_FLOOR_HZ);
        assert_eq!(kinds(&ready(&steep)), ["PossibleTranscode"]);
    }

    #[test]
    fn abstention_fires_below_the_floor_for_a_lossless_file_at_44_1_khz() {
        let mut facts = transcode_facts();
        facts.cutoff_hz = Some(NARROW_BAND_FLOOR_HZ - 1.0);
        facts.bandwidth_hz = Some(NARROW_BAND_FLOOR_HZ - 1.0);
        assert_eq!(
            findings(&ready(&facts)),
            [] as [crate::app::fidelity::Finding; 0]
        );
        assert_eq!(finding_mask(&ready(&facts)), 0);
        assert_eq!(
            abstention(&ready(&facts)),
            Some(Abstention::NarrowBand {
                bandwidth_hz: NARROW_BAND_FLOOR_HZ - 1.0
            })
        );
    }

    #[test]
    fn abstention_is_derived_from_the_bandwidth_not_the_cutoff() {
        let mut facts = transcode_facts();
        facts.cutoff_hz = Some(NARROW_BAND_FLOOR_HZ - 1.0);
        facts.bandwidth_hz = Some(9_000.0);
        assert_eq!(abstention(&ready(&facts)), None);
    }

    #[test]
    fn abstention_never_fires_at_or_above_the_floor() {
        let mut facts = fullband_facts();
        facts.bandwidth_hz = Some(NARROW_BAND_FLOOR_HZ);
        assert_eq!(abstention(&ready(&facts)), None);

        let mut narrow = transcode_facts();
        narrow.cutoff_hz = Some(NARROW_BAND_FLOOR_HZ - 1.0);
        narrow.bandwidth_hz = Some(NARROW_BAND_FLOOR_HZ + 1.0);
        narrow.edge_db_per_octave = Some(20.0);
        narrow.dead_zone_share = Some(0.9);
        narrow.cutoff_stability_share = Some(0.5);
        narrow.cutoff_spread_khz = Some(4.0);
        assert_eq!(abstention(&ready(&narrow)), None);
    }

    #[test]
    fn abstention_needs_a_lossless_file_at_or_above_44_1_khz_and_a_bandwidth() {
        let mut low_rate = transcode_facts();
        low_rate.cutoff_hz = Some(NARROW_BAND_FLOOR_HZ - 1.0);
        low_rate.bandwidth_hz = Some(NARROW_BAND_FLOOR_HZ - 1.0);
        low_rate.sample_rate = 32_000;
        assert_eq!(abstention(&ready(&low_rate)), None);

        let mut lossy = transcode_facts();
        lossy.cutoff_hz = Some(NARROW_BAND_FLOOR_HZ - 1.0);
        lossy.bandwidth_hz = Some(NARROW_BAND_FLOOR_HZ - 1.0);
        lossy.codec = AudioCodec::Mp3;
        assert_eq!(abstention(&ready(&lossy)), None);

        let mut missing = transcode_facts();
        missing.cutoff_hz = Some(NARROW_BAND_FLOOR_HZ - 1.0);
        missing.bandwidth_hz = None;
        assert_eq!(abstention(&ready(&missing)), None);

        let facts = transcode_facts();
        assert_eq!(abstention(&failed(Some("boom"))), None);
        assert_eq!(abstention(&silent(&silent_facts())), None);
        let _ = &facts;
    }

    #[test]
    fn the_three_spectrum_levels_are_mutually_exclusive() {
        let mut narrow = transcode_facts();
        narrow.cutoff_hz = Some(NARROW_BAND_FLOOR_HZ + 100.0);
        narrow.edge_db_per_octave = Some(20.0);
        narrow.dead_zone_share = Some(0.9);
        narrow.cutoff_stability_share = Some(0.5);
        narrow.cutoff_spread_khz = Some(3.0);

        for facts in [transcode_facts(), transcode_facts_with(20_000.0), narrow] {
            let produced = findings(&ready(&facts));
            let levels = produced
                .iter()
                .filter(|finding| {
                    matches!(
                        finding,
                        Finding::PossibleTranscode { .. } | Finding::PossibleNarrowBand { .. }
                    )
                })
                .count();
            assert_eq!(levels, 1, "exactly one spectrum level fires: {produced:?}");
            assert!(!produced.is_empty());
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
    fn upscale_accepts_the_fingerprint_as_spectrum_evidence_without_a_new_finding() {
        let mut fingerprinted = upscale_facts();
        fingerprinted.dead_zone_share = Some(UPSCALE_FINGERPRINT_MIN_DEAD_ZONE_SHARE);
        fingerprinted.resample_fingerprint = Some(ResampleFingerprint::HalfSampleRate);
        assert_eq!(kinds(&ready(&fingerprinted)), ["PossibleUpscale"]);

        let mut unlabelled = upscale_facts();
        unlabelled.dead_zone_share = Some(UPSCALE_FINGERPRINT_MIN_DEAD_ZONE_SHARE);
        assert_eq!(
            findings(&ready(&unlabelled)),
            [] as [crate::app::fidelity::Finding; 0]
        );

        let mut quarter = upscale_facts();
        quarter.dead_zone_share = Some(UPSCALE_FINGERPRINT_MIN_DEAD_ZONE_SHARE);
        quarter.resample_fingerprint = Some(ResampleFingerprint::QuarterSampleRate);
        assert_eq!(kinds(&ready(&quarter)), ["PossibleUpscale"]);

        let mut still_sparse = upscale_facts();
        still_sparse.dead_zone_share = Some(UPSCALE_FINGERPRINT_MIN_DEAD_ZONE_SHARE - 0.01);
        still_sparse.resample_fingerprint = Some(ResampleFingerprint::HalfSampleRate);
        assert!(!kinds(&ready(&still_sparse)).contains(&"PossibleUpscale"));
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
        assert_eq!(
            findings(&ready(&at_16)),
            [] as [crate::app::fidelity::Finding; 0]
        );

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
        assert_eq!(
            findings(&ready(&at_17)),
            [] as [crate::app::fidelity::Finding; 0]
        );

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
        assert_eq!(
            findings(&ready(&no_declared)),
            [] as [crate::app::fidelity::Finding; 0]
        );

        let mut no_effective = fullband_facts();
        no_effective.bit_depth = Some(24);
        no_effective.effective_bit_depth = None;
        assert_eq!(
            findings(&ready(&no_effective)),
            [] as [crate::app::fidelity::Finding; 0]
        );

        let mut lossy = fullband_facts();
        lossy.codec = AudioCodec::Aac;
        lossy.bit_depth = Some(24);
        lossy.effective_bit_depth = Some(16);
        assert_eq!(
            findings(&ready(&lossy)),
            [] as [crate::app::fidelity::Finding; 0]
        );
    }

    // --- Unreadable and status handling ---

    #[test]
    fn failed_rows_report_the_stored_error() {
        let input = failed(Some("decode failed: unsupported header"));
        assert_eq!(kinds(&input), ["Unreadable"]);
        assert_eq!(
            findings(&input)[0],
            Finding::Unreadable {
                reason: "decode failed: unsupported header".to_owned()
            }
        );
    }

    #[test]
    fn failed_rows_without_an_error_report_unknown_error() {
        let input = failed(None);
        assert_eq!(kinds(&input), ["Unreadable"]);
        assert_eq!(
            findings(&input)[0],
            Finding::Unreadable {
                reason: UNKNOWN_ERROR_REASON.to_owned()
            }
        );
    }

    #[test]
    fn failed_rows_ignore_facts_and_yield_only_unreadable() {
        let facts = transcode_facts();
        let input = FindingInput {
            status: FidelityStatus::Failed,
            facts: Some(&facts),
            error: Some("probe failed: unknown"),
            deep_outcome: None,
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
                deep_outcome: None,
            },
            FindingInput {
                status: FidelityStatus::Silent,
                facts: None,
                error: Some("not a failure"),
                deep_outcome: None,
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
                deep_outcome: None,
            },
            FindingInput {
                status: FidelityStatus::Silent,
                facts: None,
                error: None,
                deep_outcome: None,
            },
        ] {
            assert_eq!(findings(&input), [] as [crate::app::fidelity::Finding; 0]);
            assert_eq!(finding_mask(&input), 0);
        }
    }

    #[test]
    fn a_clean_silent_row_invents_no_number_and_fires_nothing() {
        let facts = silent_facts();
        assert_eq!(
            findings(&silent(&facts)),
            [] as [crate::app::fidelity::Finding; 0]
        );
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
                    sources: TranscodeSource::Spectrum,
                    cutoff_hz: Some(16_900.0),
                    edge_db_per_octave: Some(120.0),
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
            (
                Finding::PossibleNarrowBand {
                    cutoff_hz: 20_000.0,
                    reason: NarrowBandReason::AmbiguityBand,
                },
                1 << 7,
            ),
            (Finding::PossibleMixedSources, 1 << 8),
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
        // A narrow-band row carries the new bit.
        let mut narrow = transcode_facts();
        narrow.cutoff_hz = Some(20_000.0);

        // Upscale fires on its own facts shape.
        let upscale = upscale_facts();
        // Failed fires Unreadable alone.
        let failure = failed(Some("boom"));

        for input in [
            ready(&fullband_facts()),
            silent(&silent_facts()),
            ready(&stacked),
            silent(&stacked),
            ready(&narrow),
            ready(&upscale),
            failure,
            FindingInput {
                status: FidelityStatus::Ready,
                facts: None,
                error: None,
                deep_outcome: None,
            },
        ] {
            let expected = findings(&input)
                .iter()
                .fold(0_u64, |mask, finding| mask | finding.mask_bit());
            assert_eq!(finding_mask(&input), expected, "input {:?}", input.status);
        }
        assert_eq!(finding_mask(&ready(&stacked)), 0b010_1111);
        assert_eq!(finding_mask(&ready(&narrow)), 1 << 7);
        assert_eq!(finding_mask(&ready(&upscale)), 1 << 4);
        assert_eq!(finding_mask(&failure), 1 << 6);
    }

    // --- Deep verification outcomes ---

    #[test]
    fn deep_likely_transcode_on_a_clean_spectrum_adds_a_deep_source_transcode() {
        let facts = fullband_facts();
        let input = ready_with_deep(&facts, DeepFidelityOutcome::LikelyTranscode);
        assert_eq!(kinds(&input), ["PossibleTranscode"]);
        match &findings(&input)[0] {
            Finding::PossibleTranscode {
                sources,
                cutoff_hz,
                edge_db_per_octave,
            } => {
                assert_eq!(*sources, TranscodeSource::Deep);
                assert_eq!(*cutoff_hz, None, "the spectrum rule did not measure it");
                assert_eq!(*edge_db_per_octave, None);
            }
            other => panic!("expected PossibleTranscode, got {other:?}"),
        }
        assert_eq!(finding_mask(&input), 1 << 3);
    }

    #[test]
    fn deep_likely_transcode_merges_into_an_existing_spectrum_transcode() {
        let facts = transcode_facts();
        let input = ready_with_deep(&facts, DeepFidelityOutcome::LikelyTranscode);
        assert_eq!(kinds(&input), ["PossibleTranscode"]);
        match &findings(&input)[0] {
            Finding::PossibleTranscode {
                sources,
                cutoff_hz,
                edge_db_per_octave,
            } => {
                assert_eq!(*sources, TranscodeSource::SpectrumAndDeep);
                assert!(
                    cutoff_hz.is_some_and(|cutoff| (cutoff - 16_900.0).abs() < f64::EPSILON),
                    "the spectrum measurement is kept"
                );
                assert!(edge_db_per_octave.is_some_and(|edge| (edge - 120.0).abs() < f64::EPSILON));
            }
            other => panic!("expected PossibleTranscode, got {other:?}"),
        }
        assert_eq!(finding_mask(&input), 1 << 3);
        assert_eq!(
            findings(&input)
                .iter()
                .filter(|finding| matches!(finding, Finding::PossibleTranscode { .. }))
                .count(),
            1,
            "at most one PossibleTranscode when both sources fire"
        );
    }

    #[test]
    fn deep_mixed_sources_adds_the_mixed_sources_finding_and_bit() {
        let facts = fullband_facts();
        let input = ready_with_deep(&facts, DeepFidelityOutcome::MixedSources);
        assert_eq!(kinds(&input), ["PossibleMixedSources"]);
        assert_eq!(finding_mask(&input), 1 << 8);
        assert_ne!(PROVENANCE_FINDING_BITS & (1 << 8), 0);
    }

    #[test]
    fn deep_possibly_lossy_inconclusive_and_consistent_add_no_finding() {
        let facts = fullband_facts();
        for outcome in [
            DeepFidelityOutcome::PossiblyLossy,
            DeepFidelityOutcome::Inconclusive,
            DeepFidelityOutcome::Consistent,
        ] {
            let input = ready_with_deep(&facts, outcome);
            assert_eq!(
                findings(&input),
                [] as [crate::app::fidelity::Finding; 0],
                "deep outcome {outcome:?} adds no finding"
            );
            assert_eq!(finding_mask(&input), 0);
        }
    }

    #[test]
    fn deep_outcome_is_ignored_on_a_failed_row() {
        let facts = fullband_facts();
        let input = FindingInput {
            status: FidelityStatus::Failed,
            facts: None,
            error: Some("boom"),
            deep_outcome: Some(DeepFidelityOutcome::LikelyTranscode),
        };
        assert_eq!(kinds(&input), ["Unreadable"]);
        assert_eq!(finding_mask(&input), 1 << 6);
        let _ = &facts;
    }

    #[test]
    fn deep_and_spectrum_findings_coexist_and_the_mask_is_the_or() {
        let facts = transcode_facts();
        let input = ready_with_deep(&facts, DeepFidelityOutcome::MixedSources);
        let produced = findings(&input);
        let kinds: Vec<&str> = produced.iter().map(Finding::kind).collect();
        assert_eq!(kinds, ["PossibleTranscode", "PossibleMixedSources"]);
        assert_eq!(finding_mask(&input), (1 << 3) | (1 << 8));
    }

    // --- Analysis version ---

    #[test]
    fn analysis_version_is_3_with_the_three_level_spectrum_rules() {
        assert_eq!(FIDELITY_ANALYSIS_VERSION, 3);
    }

    #[test]
    fn deep_fidelity_version_starts_at_1() {
        assert_eq!(DEEP_FIDELITY_VERSION, 1);
    }
}
