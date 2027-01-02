//! Port traits for library infrastructure.
//!
//! Infrastructure implementations (lofty metadata, image cover, walkdir scanner,
//! notify watcher) live in `riff-infra` and implement these traits.

use crate::app::errors::LibraryError;
use crate::domain::TrackId;
use crate::domain::volume::{VolumeChangeEvent, VolumeSnapshot};
use riff_persistence::fidelity::{DeepFidelityOutcome, FidelityFacts, FidelityStatus};
pub use riff_persistence::tag_edit::{
    ReplayGainTags, TagChange, TagEdit, TagField, TagOverride, TagValue,
};
use riff_persistence::thumbnail::EncodedThumbnail;
use riff_persistence::track::CoverSource;
use std::time::Duration;

/// Audio format information returned by decoder.
#[derive(Debug, Clone)]
pub struct AudioFormatInfo {
    pub sample_rate: u32,
    pub channels: u16,
}

/// Trait for metadata readers (implemented by infrastructure).
pub trait MetadataReader: Send + Sync {
    /// Read all metadata from a file.
    fn read_all(
        &self,
        path: &std::path::Path,
    ) -> Result<(TrackMetadata, Duration, CoverSource, AudioFormatInfo), LibraryError>;

    /// Read the metadata and audio facts a scan stores, without materializing
    /// cover art (the scan discards the cover source; cover reads happen
    /// separately). Defaults to `read_all` for adapters with no cheaper path.
    fn read_for_scan(
        &self,
        path: &std::path::Path,
    ) -> Result<(TrackMetadata, Duration, AudioFormatInfo), LibraryError> {
        let (metadata, duration, _cover, format) = self.read_all(path)?;
        Ok((metadata, duration, format))
    }

    /// Read only the cover source from a file (lighter weight than full metadata read).
    fn read_cover_source(&self, path: &std::path::Path) -> Result<CoverSource, LibraryError>;
}

/// Trait for metadata (tag) writers (implemented by infrastructure): the
/// explicit Tag Export's path (ADR 0024). No Tag Edit calls it — a user edit
/// is a Store-only change materialized from the imported base tags and the
/// user's overrides.
pub trait MetadataWriter: Send {
    /// Write the given edit to the file at `path`: a `Set` field writes its
    /// tag, a `Clear` removes it, and an absent field leaves the file
    /// untouched.
    fn write_tags(&self, path: &std::path::Path, edit: &TagEdit) -> Result<(), LibraryError>;
}

/// Trait for `ReplayGain` tag writers (implemented by infrastructure): the
/// explicit Tag Export's path, and no pass or edit calls it.
///
/// `ReplayGain` travels its own write path, never the Metadata one: the
/// [`TagEdit`] DTO stays closed. The string contract is the reader's
/// gain-string parser's, so anything riff writes, riff and every other
/// player read back — ` dB`-suffixed gains, bare-ratio peaks — with Opus
/// per RFC 7845 (R128-convention gains in their Q7.8 unit encoding).
pub trait ReplayGainWriter: Send {
    /// Write the given `ReplayGain` facts to the file at `path`.
    fn write_replaygain(
        &self,
        path: &std::path::Path,
        tags: &ReplayGainTags,
    ) -> Result<(), LibraryError>;
}

/// One Track's `ReplayGain` 2.0 measurement: the track gain against the
/// −18 LUFS reference, and the track's true peak as a linear ratio. The
/// album aggregate is computed from these plus each member's duration — see
/// [`crate::app::replaygain::album_aggregate`].
///
/// Both fields are finite. A Track with no loudness verdict — digital silence,
/// which the BS.1770 gate reports as no energy at all — lands the domain's
/// no-verdict pair ([`crate::app::replaygain::REPLAYGAIN_FALLBACK_GAIN_DB`]
/// and [`crate::app::replaygain::REPLAYGAIN_FALLBACK_PEAK`]) rather than an
/// infinite gain, which no tag form, player, or Album aggregate can honor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackLoudness {
    /// Track gain in dB: the value that brings this Track to the reference
    /// loudness. Negative attenuates, positive amplifies (peak-capped).
    pub track_gain_db: f32,
    /// True peak as a linear ratio (0..=1+); caps the applied gain so
    /// amplified samples cannot clip.
    pub track_peak: f32,
}

/// Trait for loudness analyzers (implemented by infrastructure over the
/// decoder stack and the `ebur128` crate). The measurement standard is
/// `ReplayGain` 2.0 — BS.1770 integrated loudness against a −18 LUFS
/// reference, true-peak measurement; `ReplayGain` 1.0 is never produced.
pub trait LoudnessAnalyzer: Send + Sync {
    /// Decode and measure one audio file. One decode yields the Track's own
    /// values; its contribution to the Album aggregate is the same
    /// measurement plus the member's duration at aggregation time.
    ///
    /// A file that yields no loudness verdict — digital silence, whose gated
    /// BS.1770 measurement has no energy to report — returns the no-verdict
    /// pair, not an error and not an infinite gain: the values a measurement
    /// returns are always finite and writable.
    fn measure_track(&self, path: &std::path::Path) -> Result<TrackLoudness, LibraryError>;
}
/// One Track's successful Fidelity analysis: the status and the full fact
/// set one decode produced.
///
/// `Ok` from [`FidelityAnalyzer::analyze_track`] carries only
/// [`FidelityStatus::Ready`] or [`FidelityStatus::Silent`]; failures are
/// [`LibraryError::Fidelity`] errors.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackAnalysis {
    pub status: FidelityStatus,
    pub facts: FidelityFacts,
}

/// A source file's identity stamp: its length in bytes and its modification
/// time in UTC epoch nanoseconds. The Fidelity Passport stores the stamp
/// beside each analysis so a file replaced behind the same path is detected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceStamp {
    /// Size of the source file in bytes.
    pub len: u64,
    /// Modification time in UTC epoch nanoseconds.
    pub mtime_nanos: i64,
}

/// Trait for Fidelity analyzers (implemented by infrastructure over the
/// decoder stack, the `ebur128` meter, and a streamed `realfft` STFT).
///
/// The analyzer decodes the file exactly once, never writes a file or tag,
/// and never touches the Application Store.
pub trait FidelityAnalyzer: Send + Sync {
    /// Decode and measure one audio file for its Fidelity Passport.
    ///
    /// Returns `Ready` or `Silent` on success; a decode or read failure is a
    /// [`LibraryError::Fidelity`] carrying the path and reason.
    fn analyze_track(&self, path: &std::path::Path) -> Result<TrackAnalysis, LibraryError>;
}

/// Trait for Fidelity source-stamp readers (implemented by infrastructure over
/// filesystem metadata).
pub trait FidelitySourceStamps: Send + Sync {
    /// Read the file length and nanosecond modification time of `path`.
    ///
    /// A metadata failure is a [`LibraryError::Fidelity`] carrying the path
    /// and reason.
    fn stamp(&self, path: &std::path::Path) -> Result<SourceStamp, LibraryError>;
}

/// What a deep verification scan measured beside its outcome.
///
/// Only the evidence riff presents in its own terms crosses this boundary:
/// the measured cutoff frequency, whether a codec frame fingerprint was
/// found. No choon wording, score, probability, or confidence reaches riff.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeepEvidence {
    /// The measured cutoff frequency in hertz, when the scan measured one.
    pub cutoff_hz: Option<f64>,
    /// Whether the scan found a codec frame fingerprint in the samples.
    pub grid_found: bool,
}

/// One deep verification scan's result: the typed outcome and its measured
/// evidence.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeepScanResult {
    /// The typed deep outcome the pass maps to Findings and the stored row.
    pub outcome: DeepFidelityOutcome,
    /// The measured evidence riff keeps from the scan.
    pub evidence: DeepEvidence,
}

/// The per-scan controls a deep verification scanner honours.
///
/// The pass hands one instance per Track: the shared cancel token the scan
/// observes, an optional deadline after which the scan returns what it has,
/// and a progress callback reporting the scan's own progress in thousandths
/// of its work.
pub struct DeepScanOptions<'a> {
    /// The shared cancel token; once cancelled the scan stops and reports
    /// [`LibraryError`] (never an outcome).
    pub cancel: &'a riff_load_balancer::app::cancel_token::CancelToken,
    /// Optional wall-clock deadline after which the scan stops with what it
    /// has.
    pub deadline: Option<std::time::Duration>,
    /// Reports the scan's progress, in thousandths (0..=1000) of its work.
    pub progress: &'a mut dyn FnMut(u32),
}

/// Trait for deep lossless verification scanners (implemented by
/// infrastructure over choon).
///
/// The scanner reads one file and returns a typed deep outcome plus the
/// evidence riff keeps; a failure is a [`LibraryError::Fidelity`] carrying the
/// path and reason. It never touches the Application Store, sessions, tags, or
/// audio files: it opens the file read-only and nothing else.
pub trait DeepFidelityScanner: Send + Sync {
    /// Deep-scan one audio file.
    ///
    /// Returns the typed outcome on success; a read failure, an unsupported
    /// file, a cancellation, or an exhausted deadline is a
    /// [`LibraryError::Fidelity`] carrying the path and reason.
    fn scan(
        &self,
        path: &std::path::Path,
        options: DeepScanOptions<'_>,
    ) -> Result<DeepScanResult, LibraryError>;
}

/// One Track's bounded spectrogram grid for the Fidelity pane.
///
/// `values` is row-major, low frequency to high frequency, one byte per cell:
/// `0` is the floor at -90 dBFS and `255` is full scale (0 dBFS). The grid is
/// at most 1024 time columns by 256 frequency rows and
/// `values.len() == width * height`.
#[derive(Debug, Clone, PartialEq)]
pub struct Spectrogram {
    pub width: u16,
    pub height: u16,
    pub values: Vec<u8>,
    /// Nyquist frequency of the decoded audio, in hertz.
    pub max_frequency_hz: u32,
    /// Decoded duration of the audio, in seconds.
    pub duration_secs: f32,
}

/// One Track's in-memory Fidelity inspector data: the spectrogram grid and
/// the 120-bin short-term loudness histogram.
///
/// The histogram has 0.5 LU bins from -60 to 0 LUFS; values below -60 LUFS
/// land in bin 0 and the 0 LUFS end (and above) lands in the last bin.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackInspection {
    pub track_id: TrackId,
    pub spectrogram: Spectrogram,
    pub loudness_histogram: Vec<u16>,
}

/// Trait for Fidelity inspectors (implemented by infrastructure over the
/// decoder stack, the analyzer's decode path, and a streamed `realfft` STFT).
///
/// The inspector decodes the file once, never writes the store or a file, and
/// returns a zeroed grid and histogram for a silent Track. A decode failure is
/// a [`LibraryError::Fidelity`] carrying the path and reason.
pub trait FidelityInspector: Send + Sync {
    /// Decode and inspect one Track's audio for the Fidelity pane.
    fn inspect_track(&self, id: &TrackId) -> Result<TrackInspection, LibraryError>;
}

/// One Track's acoustic fingerprint: the raw sub-fingerprint sequence the
/// matcher scores, the compressed bytes the store persists, the measured
/// audio duration, and the algorithm version that produced both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackFingerprint {
    /// Raw 32-bit sub-fingerprints, in time order.
    pub raw: Vec<u32>,
    /// Compressed fingerprint BLOB, produced from `raw` for storage.
    pub compressed: Vec<u8>,
    /// Measured duration of the decoded audio.
    pub duration: Duration,
    /// Version of the fingerprint algorithm that produced this fingerprint.
    pub algorithm_version: u32,
}

/// The typed result of analyzing one file's audio for a fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FingerprintOutcome {
    /// The file decoded and yielded a fingerprint usable for matching.
    Ready(TrackFingerprint),
    /// The file decoded, but holds less audio than the fingerprint minimum.
    TooShort { duration: Duration },
    /// The file could not be opened or decoded (corrupt or unsupported).
    Unreadable { reason: String },
}

/// Trait for acoustic fingerprinters (implemented by infrastructure over the
/// selected fingerprint engine). The engine never leaks through this port:
/// matching and blocking score the raw `u32` sequence, and storage persists
/// the compressed bytes the adapter hands back.
pub trait AudioFingerprinter: Send + Sync {
    /// Decode the audio at `path` and fingerprint it, regardless of tags.
    ///
    /// A short but decodable file answers `TooShort`; a file that cannot be
    /// opened or decoded answers `Unreadable`. Adapter-level failures (for
    /// example the engine rejecting the stream shape) surface as
    /// `LibraryError::Fingerprint`.
    fn fingerprint_track(&self, path: &std::path::Path)
    -> Result<FingerprintOutcome, LibraryError>;

    /// Compress a raw fingerprint into the bytes the store persists.
    fn compress_fingerprint(&self, raw: &[u32]) -> Result<Vec<u8>, LibraryError>;

    /// Decompress persisted fingerprint bytes back into the raw sequence the
    /// matcher scores.
    fn decompress_fingerprint(&self, compressed: &[u8]) -> Result<Vec<u32>, LibraryError>;
}

/// Trait for cover art loaders (implemented by infrastructure).
pub trait CoverLoader: Send + Sync {
    /// Decode `source` into RGBA8 pixels scaled to fit within `size`, or
    /// `Ok(None)` when there is no cover. The decode lives here rather than in
    /// the caller so no consumer — least of all the UI's render loop — pays
    /// for it.
    fn load_cover(
        &self,
        source: &CoverSource,
        size: RequestedSize,
    ) -> Result<Option<DecodedCover>, LibraryError>;

    /// Decode bytes that arrived from somewhere *other* than a `CoverSource` —
    /// the Thumbnail cache — and fit them into `size`.
    ///
    /// Reached through this port rather than called directly because the one
    /// decode implementation is `riff-infra`'s, and the resolver that needs it
    /// sits below it in the dependency chain. Split out of `load_cover` so the
    /// cached route and the source route cannot drift apart.
    fn decode_thumbnail(
        &self,
        bytes: &[u8],
        size: RequestedSize,
    ) -> Result<DecodedCover, LibraryError>;

    /// Encode a decoded Cover into the bytes the Thumbnail cache stores.
    fn encode_thumbnail(&self, cover: &DecodedCover) -> Result<EncodedThumbnail, LibraryError>;
}

/// Trait for filesystem watchers (implemented by infrastructure).
///
/// Watches directory roots for audio-file changes; debounced batches of
/// changed paths are delivered over a channel wired at construction time, not
/// through these methods. The watcher manager codes against this port and
/// never names the concrete adapter — the composition root injects the real
/// watcher. Errors carry a human-readable reason string so no infrastructure
/// error type leaks into the application layer.
pub trait FilesystemWatch: Send {
    /// Register `path` for recursive watching. On failure the `Err` carries
    /// the raw reason, which the caller prefixes into the user-facing
    /// `WatchState::Warning` diagnostic.
    fn watch(&mut self, path: &std::path::Path) -> Result<(), LibraryError>;

    /// Stop watching `path`. Failures are surfaced for symmetry but callers
    /// typically ignore them — unwatching an already-gone root is not a
    /// user-facing error.
    fn unwatch(&mut self, path: &std::path::Path) -> Result<(), LibraryError>;
}

/// Trait for volume observers (implemented by infrastructure).
///
/// Reports the mounted volumes, their identities, mount paths, kinds,
/// read-only state, and observed path policies, plus neutral change events
/// for the volume set. It is a fact source only: it does not decide which
/// Library Path is available, does not touch the Application Store, and
/// carries no UI types. The platform adapters live in `riff-infra`; the fake
/// [`crate::test_support::FakeVolumeObserver`] serves lifecycle tests.
pub trait VolumeObserver: Send + Sync {
    /// The volumes mounted at the time of the call.
    fn snapshot(&self) -> VolumeSnapshot;

    /// The volume change events observed since the previous poll, in order
    /// they occurred. Polling drains the pending events.
    fn poll_changes(&self) -> Vec<VolumeChangeEvent>;

    /// Write the collection marker file for `marker_id` at the volume's
    /// mount root. Only called after an explicit user opt-in; the observer
    /// never writes a marker while merely observing volumes.
    fn write_collection_marker(
        &self,
        _mount_path: &std::path::Path,
        _marker_id: &str,
    ) -> Result<(), LibraryError> {
        Err(LibraryError::Io(
            "collection marker writes are not supported by this observer".to_owned(),
        ))
    }
}

/// Whether a Track file or root under a registered Library Path may be
/// scanned or analysed right now.
///
/// This is the narrow seam the Library Scan Worker and the analysis passes
/// consult before touching a file: a Library Path whose volume is absent,
/// whose volume moved (relocation pending), or whose last mount path is
/// occupied by a different volume reports its paths unavailable. Paths under
/// no registered Library Path are eligible (ad-hoc roots); the backend's
/// adapter answers that by treating an unmatched path as available.
///
/// The check is a side-effect-free read of the current availability state.
/// Implementations must not hold a lock that a scan or analysis worker keeps,
/// and must not start a scan, write the Store, or render anything.
pub trait RootAvailability: Send + Sync {
    /// Whether `path` may be scanned or analysed right now.
    fn is_path_available(&self, path: &std::path::Path) -> bool;
}

/// The default [`RootAvailability`]: every path is available.
///
/// Compositions and tests with no Library Path session to consult use this so
/// the gating seam stays explicit without inventing a second behaviour.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AlwaysAvailable;

impl RootAvailability for AlwaysAvailable {
    fn is_path_available(&self, _path: &std::path::Path) -> bool {
        true
    }
}

/// The display box the caller wants the cover to fit within.
///
/// Defined in the shared contract crate so the frontend's cover tile can name
/// it without an edge to this crate; re-exported here so the port traits that
/// take it stay self-describing.
pub use riff_persistence::thumbnail::RequestedSize;

/// Cover art decoded to RGBA8 pixels by the [`CoverLoader`] adapter.
///
/// A plain struct with no image-decoding dependency in this crate: the
/// decoding itself is `riff-infra`'s job, and this is only the shape its
/// result crosses the port boundary in. Produced on the cover worker thread,
/// so a consumer's remaining work is the cheap wrap-and-upload step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedCover {
    /// Unpremultiplied RGBA8, row-major, length `width * height * 4`.
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

use crate::domain::TrackMetadata;
