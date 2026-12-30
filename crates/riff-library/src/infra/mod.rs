//! Infrastructure port traits for library.
//!
//! This module contains the port traits that infrastructure implements:
//! - `MetadataReader` — reading audio metadata
//! - `MetadataWriter` — writing audio metadata
//! - `CoverLoader` — loading cover art
//! - `FilesystemWatch` — filesystem watching
//! - `LoadMonitor` — sampling CPU, disk I/O, and memory pressure
//! - `ThreadQos` — requesting the OS background scheduling class for a worker

pub mod ports;

pub use ports::{
    AlwaysAvailable, AudioFingerprinter, AudioFormatInfo, CoverLoader, DecodedCover,
    FidelityAnalyzer, FidelityInspector, FidelitySourceStamps, FilesystemWatch, FingerprintOutcome,
    LoadMonitor, LoudnessAnalyzer, MetadataReader, MetadataWriter, NoopThreadQos, ReplayGainTags,
    ReplayGainWriter, RequestedSize, RootAvailability, SourceStamp, Spectrogram, TagChange,
    TagEdit, TagField, TagOverride, TagValue, ThreadQos, ThreadQosClass, TrackAnalysis,
    TrackFingerprint, TrackInspection, TrackLoudness, VolumeObserver,
};
