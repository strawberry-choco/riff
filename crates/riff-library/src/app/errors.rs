use thiserror::Error;

/// Failures raised by the music collection: metadata read and write, cover
/// loading, and filesystem IO.
#[derive(Error, Debug, Clone)]
pub enum LibraryError {
    #[error("Metadata read error: {0}")]
    MetadataRead(String),
    #[error("Failed to write tags: {0}")]
    MetadataWrite(String),
    #[error("Cover load error: {0}")]
    CoverLoad(String),
    #[error("Loudness measurement error: {0}")]
    Loudness(String),
    #[error("Fidelity error: {0}")]
    Fidelity(String),
    #[error("Fingerprint error: {0}")]
    Fingerprint(String),
    #[error("IO error: {0}")]
    Io(String),
}
