//! Port traits for library infrastructure.
//!
//! The single definitions live in [`crate::infra::ports`]; this module
//! re-exports them so application-layer code (scan, scan service) keeps its
//! historical `crate::app::traits::` import paths. Infrastructure
//! implementations (lofty metadata, image cover, walkdir scanner, notify
//! watcher) live in `riff-infra` and implement these traits.

pub use crate::infra::ports::{
    AlwaysAvailable, AudioFingerprinter, AudioFormatInfo, CoverLoader, DecodedCover,
    FidelityAnalyzer, FidelityInspector, FidelitySourceStamps, FilesystemWatch, FingerprintOutcome,
    LoudnessAnalyzer, MetadataReader, MetadataWriter, NoopThreadQos, ReplayGainTags,
    ReplayGainWriter, RequestedSize, RootAvailability, SourceStamp, Spectrogram, TagChange,
    TagEdit, TagField, TagOverride, TagValue, ThreadQos, ThreadQosClass, TrackAnalysis,
    TrackFingerprint, TrackInspection, TrackLoudness, VolumeObserver,
};
pub use riff_persistence::track::CoverSource;
