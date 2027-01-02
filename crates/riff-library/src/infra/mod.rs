//! Infrastructure port traits for library.
//!
//! This module contains the port traits that infrastructure implements:
//! - `MetadataReader` — reading audio metadata
//! - `MetadataWriter` — writing audio metadata
//! - `CoverLoader` — loading cover art
//! - `FilesystemWatch` — filesystem watching

pub mod ports;

pub use ports::{
    AlwaysAvailable, AudioFingerprinter, AudioFormatInfo, CoverLoader, DecodedCover, DeepEvidence,
    DeepFidelityScanner, DeepScanOptions, DeepScanResult, FidelityAnalyzer, FidelityInspector,
    FidelitySourceStamps, FilesystemWatch, FingerprintOutcome, LoudnessAnalyzer, MetadataReader,
    MetadataWriter, ReplayGainTags, ReplayGainWriter, RequestedSize, RootAvailability, SourceStamp,
    Spectrogram, TagChange, TagEdit, TagField, TagOverride, TagValue, TrackAnalysis,
    TrackFingerprint, TrackInspection, TrackLoudness, VolumeObserver,
};
