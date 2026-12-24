//! Infrastructure port traits for library.
//!
//! This module contains the port traits that infrastructure implements:
//! - `MetadataReader` — reading audio metadata
//! - `MetadataWriter` — writing audio metadata
//! - `CoverLoader` — loading cover art
//! - `FilesystemWatch` — filesystem watching

pub mod ports;

pub use ports::{
    AudioFingerprinter, AudioFormatInfo, CoverLoader, DecodedCover, FidelityAnalyzer,
    FidelitySourceStamps, FilesystemWatch, FingerprintOutcome, LoudnessAnalyzer, MetadataReader,
    MetadataWriter, ReplayGainTags, ReplayGainWriter, RequestedSize, SourceStamp, TagEdit,
    TrackAnalysis, TrackFingerprint, TrackLoudness,
};
