//! Port traits for library infrastructure.
//!
//! Infrastructure implementations (lofty metadata, image cover, walkdir scanner,
//! notify watcher) live in `riff-infra` and implement these traits.

use crate::app::errors::LibraryError;
use crate::domain::TrackId;
use crate::domain::load::LoadSample;
use crate::domain::volume::{VolumeChangeEvent, VolumeSnapshot};
use riff_persistence::fidelity::{FidelityFacts, FidelityStatus};
use riff_persistence::thumbnail::{EncodedThumbnail, ThumbnailBox};
use riff_persistence::track::CoverSource;
use std::time::Duration;

/// Trait for load monitors (implemented by infrastructure).
///
/// One observation of CPU, disk I/O, and memory pressure, each in
/// `0.0..=1.0`. Sampling is infallible: an unavailable metric reports zero so
/// a monitor failure cannot freeze background work.
pub trait LoadMonitor: Send + Sync {
    /// Sample the current system load.
    fn sample(&self) -> LoadSample;
}

/// The operating-system scheduling class requested for a thread.
///
/// Dedicated background worker threads request [`ThreadQosClass::Background`]
/// while the live load profile is below Full; Full keeps them at
/// [`ThreadQosClass::Normal`]. Interactive work and the coordinator, inspector,
/// audio, and interface threads never request the background class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadQosClass {
    /// Ordinary OS scheduling.
    Normal,
    /// The OS background scheduling class, where the platform offers one.
    Background,
}

/// Trait for applying an operating-system scheduling class to the calling
/// thread (implemented by infrastructure).
///
/// Advisory by contract: the implementation never fails or panics the work.
/// An OS rejection is logged at most once inside the adapter and ignored; the
/// budget's permit count remains the hard cap.
pub trait ThreadQos: Send + Sync {
    /// Request `class` for the calling thread.
    fn apply(&self, class: ThreadQosClass);
}

/// The default no-op [`ThreadQos`]: used by tests and by paths that must never
/// change the calling thread's scheduling class.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopThreadQos;

impl ThreadQos for NoopThreadQos {
    fn apply(&self, _class: ThreadQosClass) {}
}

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

/// A requested edit to a track's metadata tags.
///
/// Pure application-layer DTO: only `Some` fields are written, `None` fields
/// leave the existing tag value untouched. Contains no infrastructure types.
///
/// `ReplayGain` is deliberately not an editable field here: the [`TagEdit`]
/// DTO stays closed, and `ReplayGain` travels its own port path. Both that
/// path's writes are Store-only — the `ReplayGain` Pass commits measured
/// facts and the Inline Tag Editor's `ReplayGain` rows commit edited ones —
/// while [`ReplayGainWriter`] is the explicit Tag Export's path and neither
/// calls it.
#[derive(Debug, Clone, Default)]
pub struct TagEdit {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub genre: Option<String>,
    pub year: Option<u32>,
    pub composer: Option<String>,
    pub comment: Option<String>,
}

impl TagEdit {
    /// Whether this edit would change anything.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.artist.is_none()
            && self.album.is_none()
            && self.album_artist.is_none()
            && self.track_number.is_none()
            && self.disc_number.is_none()
            && self.genre.is_none()
            && self.year.is_none()
            && self.composer.is_none()
            && self.comment.is_none()
    }
}

/// Trait for metadata (tag) writers (implemented by infrastructure).
pub trait MetadataWriter: Send {
    /// Write the given edit to the file at `path`.
    fn write_tags(&self, path: &std::path::Path, edit: &TagEdit) -> Result<(), LibraryError>;
}

/// The Store's four `ReplayGain` facts, as one write carries them: gains in
/// dB, peaks as linear ratios. Only `Some` fields move; `None` fields leave
/// the stored value untouched — a write never clears a value it was not
/// asked to set.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ReplayGainTags {
    pub track_gain: Option<f32>,
    pub track_peak: Option<f32>,
    pub album_gain: Option<f32>,
    pub album_peak: Option<f32>,
}

impl ReplayGainTags {
    /// A write of just a Track's own measured pair.
    #[must_use]
    pub fn track_pair(gain: f32, peak: f32) -> Self {
        Self {
            track_gain: Some(gain),
            track_peak: Some(peak),
            ..Self::default()
        }
    }

    /// A write of just an Album's shared pair.
    #[must_use]
    pub fn album_pair(gain: f32, peak: f32) -> Self {
        Self {
            album_gain: Some(gain),
            album_peak: Some(peak),
            ..Self::default()
        }
    }

    /// Whether this write would change anything.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.track_gain.is_none()
            && self.track_peak.is_none()
            && self.album_gain.is_none()
            && self.album_peak.is_none()
    }

    /// Apply these facts to a Track's stored metadata: only the fields this
    /// write carries move, and a field it does not carry never clears what is
    /// there. There is no file mirror — the Store commit is the write.
    pub fn apply_to(&self, metadata: &mut TrackMetadata) {
        if let Some(gain) = self.track_gain {
            metadata.replaygain_track_gain = Some(gain);
        }
        if let Some(peak) = self.track_peak {
            metadata.replaygain_track_peak = Some(peak);
        }
        if let Some(gain) = self.album_gain {
            metadata.replaygain_album_gain = Some(gain);
        }
        if let Some(peak) = self.album_peak {
            metadata.replaygain_album_peak = Some(peak);
        }
    }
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
/// Carried on the request so the worker can hand back pixels that are already
/// the right size: the consumer never holds a full-resolution image it will
/// only ever draw at thumbnail size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestedSize {
    pub width: u32,
    pub height: u32,
}

impl From<RequestedSize> for ThumbnailBox {
    /// The display box a request wants *is* the cache entry's box — one
    /// requested size, one stored rung. Mapping rather than reusing the type
    /// keeps the persistence contract free of this crate's vocabulary.
    fn from(size: RequestedSize) -> Self {
        Self {
            width: size.width,
            height: size.height,
        }
    }
}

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

impl TagEdit {
    /// Apply only the `Some` fields of this edit to `metadata`, leaving every
    /// other field untouched. Used to refresh the Store facts after a
    /// successful write to the (source-of-truth) file tags.
    pub fn apply_to(&self, metadata: &mut TrackMetadata) {
        if let Some(ref title) = self.title {
            metadata.title = Some(title.clone());
        }
        if let Some(ref artist) = self.artist {
            metadata.artist = Some(artist.clone());
        }
        if let Some(ref album) = self.album {
            metadata.album = Some(album.clone());
        }
        if let Some(ref album_artist) = self.album_artist {
            metadata.album_artist = Some(album_artist.clone());
        }
        if let Some(track_number) = self.track_number {
            metadata.track_number = Some(track_number);
        }
        if let Some(disc_number) = self.disc_number {
            metadata.disc_number = Some(disc_number);
        }
        if let Some(ref genre) = self.genre {
            metadata.genre = Some(genre.clone());
        }
        if let Some(year) = self.year {
            metadata.year = Some(year);
        }
        if let Some(ref composer) = self.composer {
            metadata.composer = Some(composer.clone());
        }
        if let Some(ref comment) = self.comment {
            metadata.comment = Some(comment.clone());
        }
    }
}
