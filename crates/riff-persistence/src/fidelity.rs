//! A Track's Fidelity Passport: the typed codec, status, integrity, and
//! measurement facts stored in `track_fidelity` (migration 27).
//!
//! The crate stays `std`-only: the enums carry stable stored spellings,
//! [`TrackFidelity`] is the row shape the [`FidelityStore`](crate::store::FidelityStore)
//! port reads and writes, and [`FlaggedTrack`] is the row its flagged review
//! page serves. Display labels belong to the frontend; this module
//! only records and decodes what the analyzer measured.

use crate::track::{Track, TrackId};

/// The audio codec a Track was decoded as.
///
/// Known codecs carry the analyzer's mapping; any decodable codec outside the
/// known set lands in [`AudioCodec::Other`] with its name and losslessness so
/// the Passport never loses a codec it does not recognise.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AudioCodec {
    Flac,
    Pcm,
    Alac,
    Mp3,
    Aac,
    Vorbis,
    Opus,
    Other { name: String, lossless: bool },
}

impl AudioCodec {
    /// Whether the codec is lossless: `Flac`, `Pcm`, `Alac`, and an `Other`
    /// marked lossless. Lossy codecs are clipped-count-free and carry an
    /// average bitrate when known.
    #[must_use]
    pub fn is_lossless(&self) -> bool {
        match self {
            Self::Flac | Self::Pcm | Self::Alac => true,
            Self::Mp3 | Self::Aac | Self::Vorbis | Self::Opus => false,
            Self::Other { lossless, .. } => *lossless,
        }
    }

    /// The canonical stored codec name: the known codec's id or the `Other`
    /// codec's own name.
    #[must_use]
    pub fn stored_name(&self) -> &str {
        match self {
            Self::Flac => "flac",
            Self::Pcm => "pcm",
            Self::Alac => "alac",
            Self::Mp3 => "mp3",
            Self::Aac => "aac",
            Self::Vorbis => "vorbis",
            Self::Opus => "opus",
            Self::Other { name, .. } => name,
        }
    }

    /// Rebuild a codec from the stored name and losslessness flag. Known names
    /// map to their variants; anything else becomes [`AudioCodec::Other`].
    #[must_use]
    pub fn from_stored(name: &str, lossless: bool) -> Self {
        match name {
            "flac" => Self::Flac,
            "pcm" => Self::Pcm,
            "alac" => Self::Alac,
            "mp3" => Self::Mp3,
            "aac" => Self::Aac,
            "vorbis" => Self::Vorbis,
            "opus" => Self::Opus,
            _ => Self::Other {
                name: name.to_owned(),
                lossless,
            },
        }
    }
}

/// The typed outcome of one fidelity analysis, stored in
/// `track_fidelity.status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FidelityStatus {
    /// The Track was decoded and measured; `facts` is present.
    Ready,
    /// The Track decoded as silence: a successful analysis with no signal
    /// numbers, `facts` still present.
    Silent,
    /// The Track could not be analyzed or was missing its file metadata;
    /// `facts` is `None` and `error` carries the reason.
    Failed,
}

impl FidelityStatus {
    /// The exact text stored in the `status` column.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Silent => "silent",
            Self::Failed => "failed",
        }
    }

    /// Parse a stored `status` column value; `None` for a spelling outside
    /// the schema's `CHECK` list.
    #[must_use]
    pub fn from_stored(value: &str) -> Option<Self> {
        match value {
            "ready" => Some(Self::Ready),
            "silent" => Some(Self::Silent),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// The checksum/integrity result recorded for a decoded Track, stored in
/// `track_fidelity.integrity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntegrityOutcome {
    /// The container's checksum was present and matched the decoded audio.
    Verified,
    /// The container's checksum was present and did not match.
    Mismatch,
    /// The container supports a checksum but the file carried none.
    NoChecksum,
    /// The codec does not expose a checksum of the decoded audio.
    NotApplicable,
}

impl IntegrityOutcome {
    /// The exact text stored in the `integrity` column.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Mismatch => "mismatch",
            Self::NoChecksum => "no_checksum",
            Self::NotApplicable => "not_applicable",
        }
    }

    /// Parse a stored `integrity` column value; `None` for a spelling outside
    /// the schema's `CHECK` list.
    #[must_use]
    pub fn from_stored(value: &str) -> Option<Self> {
        match value {
            "verified" => Some(Self::Verified),
            "mismatch" => Some(Self::Mismatch),
            "no_checksum" => Some(Self::NoChecksum),
            "not_applicable" => Some(Self::NotApplicable),
            _ => None,
        }
    }
}

/// The resampling/upscale fingerprint: whether the peak-relative cutoff sits
/// at one of the harmonic fractions of the sample rate that a resampler
/// leaves behind. Stored as a stable spelling in `track_fidelity`; absent
/// when no cutoff was measured or the cutoff matches neither fraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResampleFingerprint {
    /// The cutoff sits at half the sample rate (Nyquist).
    HalfSampleRate,
    /// The cutoff sits at a quarter of the sample rate.
    QuarterSampleRate,
}

impl ResampleFingerprint {
    /// The exact text stored in the `resample_fingerprint` column.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HalfSampleRate => "half_sample_rate",
            Self::QuarterSampleRate => "quarter_sample_rate",
        }
    }

    /// Parse a stored `resample_fingerprint` column value; `None` for a
    /// spelling outside the schema's `CHECK` list.
    #[must_use]
    pub fn from_stored(value: &str) -> Option<Self> {
        match value {
            "half_sample_rate" => Some(Self::HalfSampleRate),
            "quarter_sample_rate" => Some(Self::QuarterSampleRate),
            _ => None,
        }
    }
}

/// The typed outcome of one deep lossless verification scan, stored in
/// `track_fidelity.deep_outcome`.
///
/// The spellings are the stable stored contract; choon's own verdict wording
/// never becomes riff's. The adapter maps choon's verdict onto these values
/// and no choon score, probability, or confidence is stored or shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeepFidelityOutcome {
    /// The scan found no evidence of lossy encoding.
    Consistent,
    /// The scan found evidence that a lossless file was encoded from a lossy
    /// source.
    LikelyTranscode,
    /// The scan found evidence that part of the audio came from a lossy
    /// source.
    MixedSources,
    /// The scan found lossy-looking evidence without a codec fingerprint.
    PossiblyLossy,
    /// The scan could not decide: too little audio, or evidence that fits more
    /// than one explanation.
    Inconclusive,
}

impl DeepFidelityOutcome {
    /// The exact text stored in the `deep_outcome` column.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Consistent => "consistent",
            Self::LikelyTranscode => "likely_transcode",
            Self::MixedSources => "mixed_sources",
            Self::PossiblyLossy => "possibly_lossy",
            Self::Inconclusive => "inconclusive",
        }
    }

    /// Parse a stored `deep_outcome` column value; `None` for a spelling
    /// outside the schema's `CHECK` list.
    #[must_use]
    pub fn from_stored(value: &str) -> Option<Self> {
        match value {
            "consistent" => Some(Self::Consistent),
            "likely_transcode" => Some(Self::LikelyTranscode),
            "mixed_sources" => Some(Self::MixedSources),
            "possibly_lossy" => Some(Self::PossiblyLossy),
            "inconclusive" => Some(Self::Inconclusive),
            _ => None,
        }
    }
}

/// Every measured and file fact a successful Track analysis records.
///
/// Optional numbers are `None` when the measurement is undefined for the file
/// (for example signal numbers on a silent Track, a declared bit depth on a
/// lossy codec, or a missing bitrate); they are never coerced to zero. The
/// `clipped_samples` and `clipped_runs` counts stay zero for lossy codecs and
/// silence.
#[derive(Debug, Clone, PartialEq)]
pub struct FidelityFacts {
    /// The codec the Track was decoded as.
    pub codec: AudioCodec,
    /// Declared or decoded sample rate in Hz.
    pub sample_rate: u32,
    /// Channel count.
    pub channels: u16,
    /// Declared sample width, `Some` only when the codec carries one.
    pub bit_depth: Option<u16>,
    /// Average bitrate for lossy codecs; `None` for lossless codecs and
    /// unknown durations.
    pub bitrate_bps: Option<u64>,
    /// BS.1770-4 gated integrated loudness in LUFS.
    pub loudness_lufs: Option<f64>,
    /// BS.1770-4 Annex 2 true peak in dBTP.
    pub true_peak_dbtp: Option<f64>,
    /// Maximum sample magnitude in dBFS.
    pub sample_peak_dbfs: Option<f64>,
    /// EBU Tech 3342 loudness range in LU.
    pub loudness_range_lu: Option<f64>,
    /// Peak to loudness ratio: `true_peak_dbtp - loudness_lufs` when both
    /// exist.
    pub plr_lu: Option<f64>,
    /// Samples at or above 0.999 full scale, lossless codecs only.
    pub clipped_samples: u64,
    /// Runs of at least three consecutive clipped samples, lossless only.
    pub clipped_runs: u64,
    /// Highest frequency whose averaged power is within 60 dB of the peak.
    pub bandwidth_hz: Option<f64>,
    /// Transition steepness from -20 dB to -60 dB relative to the peak.
    pub edge_db_per_octave: Option<f64>,
    /// Share of non-silent frames whose strongest bin above the dead-zone
    /// floor is at least 75 dB below the frame peak.
    pub dead_zone_share: Option<f64>,
    /// Highest frequency whose averaged power is within 65 dB of the
    /// average-spectrum peak: the cutoff input for the transcode and
    /// narrow-band rules. Distinct from [`Self::bandwidth_hz`] (−60 dB), whose
    /// meaning is unchanged for the upscale rule and the readout.
    pub cutoff_hz: Option<f64>,
    /// Share of non-silent frames whose highest hot bin falls in the modal
    /// 0.5 kHz bucket (the `hot_histogram` modal bucket).
    pub cutoff_stability_share: Option<f64>,
    /// P10–P90 span, in kHz, of the per-frame highest hot bin.
    pub cutoff_spread_khz: Option<f64>,
    /// Share of 0.5 kHz sub-bands in 4–16 kHz whose average power lies far
    /// below the local envelope (a spectral hole).
    pub spectral_hole_density: Option<f64>,
    /// Whether the peak-relative cutoff sits at 1/2 or 1/4 of the sample
    /// rate; `None` when no cutoff was measured or neither fraction matched.
    pub resample_fingerprint: Option<ResampleFingerprint>,
    /// Declared bit depth minus trailing zeros of the OR'd sample magnitudes.
    pub effective_bit_depth: Option<u16>,
    /// Frame count the container declares, when it declares one.
    pub expected_frames: Option<u64>,
    /// Frame count actually decoded.
    pub decoded_frames: u64,
    /// Checksum/integrity result for the decoded audio.
    pub integrity: IntegrityOutcome,
}

/// One complete `track_fidelity` row: the Track's Fidelity Passport at a
/// given analysis version, with either its facts or its failure reason.
///
/// `facts` is `Some` exactly for [`FidelityStatus::Ready`] and
/// [`FidelityStatus::Silent`] rows; [`FidelityStatus::Failed`] rows carry
/// `facts = None` and `error = Some(reason)`.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackFidelity {
    /// The Track's path — the row's key, `track_fidelity.path`.
    pub path: TrackId,
    /// The analysis version that produced this row; callers compare it with
    /// the current constant to decide freshness.
    pub analysis_version: u32,
    /// Source file length in bytes when the row was computed. `0` on a
    /// metadata failure.
    pub source_len: u64,
    /// Source file modification time in UTC epoch nanoseconds when the row
    /// was computed. `0` on a metadata failure.
    pub source_mtime_nanos: i64,
    /// The typed outcome of the analysis.
    pub status: FidelityStatus,
    /// Why the analysis failed (`None` unless `status == Failed`).
    pub error: Option<String>,
    /// Measured facts (`Some` exactly for `Ready` and `Silent`).
    pub facts: Option<FidelityFacts>,
    /// When the row was computed, in UTC epoch nanoseconds.
    pub computed_at_nanos: i64,
    /// The OR of the finding-kind bits the row carries: bit 0 `Clipped`
    /// through bit 5 `PossibleInflatedBitDepth`, bit 6 `Unreadable` on a
    /// `Failed` row, bit 7 `PossibleNarrowBand` on a narrowed spectrum, bit 8
    /// `PossibleMixedSources` from a deep scan. `0` when nothing fired.
    pub finding_mask: u64,
    /// The stored deep verification outcome, when one has run for this row.
    /// `None` until a deep scan lands or after a source-stamp change clears
    /// it.
    pub deep_outcome: Option<DeepFidelityOutcome>,
    /// The `DEEP_FIDELITY_VERSION` the deep outcome was produced under: the
    /// constant the deep phase compares to decide whether a stored outcome
    /// is fresh.
    pub deep_version: Option<u32>,
    /// When the deep outcome was recorded, in UTC epoch nanoseconds.
    pub deep_scanned_at_nanos: Option<i64>,
}

/// One flagged review-list row: a Library Track joined to the summary of its
/// Passport at the requested analysis version — the row shape
/// [`FidelityStore::flagged_rows`](crate::store::FidelityStore::flagged_rows)
/// serves. The read still filters by the flagged predicate (a non-zero
/// finding mask or a failed analysis, the same predicate the coverage
/// aggregate counts), so every served row is flagged; the summary fields are
/// the stored Passport's own `status`, `error`, `finding_mask` and measured
/// `cutoff_hz` at that version, and [`Self::finding_count`] collapses them
/// into the count the review surface shows. The cutoff rides beside the
/// Track metadata so the pure album-consistency ranking can read it without a
/// per-row store read.
#[derive(Debug, Clone)]
pub struct FlaggedTrack {
    /// The Library Track the flagged Passport belongs to.
    pub track: Track,
    /// The Passport's outcome at the requested version.
    pub status: FidelityStatus,
    /// Why the analysis failed (`Some` exactly for
    /// [`FidelityStatus::Failed`]).
    pub error: Option<String>,
    /// The Passport's stored finding mask at the requested version: bit 0
    /// `Clipped` through bit 5 `PossibleInflatedBitDepth`, bit 6
    /// `Unreadable` on a `Failed` row, bit 7 `PossibleNarrowBand` on a
    /// narrowed spectrum, bit 8 `PossibleMixedSources` from a deep scan.
    pub finding_mask: u64,
    /// The stored peak-relative cutoff in hertz the spectrum rules measured,
    /// `None` when the Passport carries no measurement (Silent or Failed rows,
    /// or a measurement that did not exist). It is the evidence the
    /// album-consistency ranking buckets, never coerced to zero.
    pub cutoff_hz: Option<f64>,
}

/// Equality compares the whole row. `Track` derives no `PartialEq` of its
/// own, so its half compares memberwise — every field, so two rows are equal
/// exactly when their Tracks and summaries are.
impl PartialEq for FlaggedTrack {
    fn eq(&self, other: &Self) -> bool {
        self.track.id == other.track.id
            && self.track.file_path == other.track.file_path
            && self.track.metadata == other.track.metadata
            && self.track.duration == other.track.duration
            && self.track.sample_rate == other.track.sample_rate
            && self.track.channels == other.track.channels
            && self.track.play_count == other.track.play_count
            && self.track.last_played == other.track.last_played
            && self.track.date_added == other.track.date_added
            && self.track.favorite == other.track.favorite
            && self.track.search_text == other.track.search_text
            && self.status == other.status
            && self.error == other.error
            && self.finding_mask == other.finding_mask
            && self.cutoff_hz == other.cutoff_hz
    }
}

impl FlaggedTrack {
    /// How many findings this row reports: a `Failed` analysis is one
    /// finding (its `Unreadable` bit), any other status reports the count of
    /// set `finding_mask` bits.
    #[must_use]
    pub fn finding_count(&self) -> usize {
        if self.status == FidelityStatus::Failed {
            1
        } else {
            usize::try_from(self.finding_mask.count_ones()).unwrap_or(usize::MAX)
        }
    }
}
