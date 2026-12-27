use riff_persistence::messages::{CommonKey, DetailMessage, Key};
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

impl LibraryError {
    /// The translation key for this failure's user-facing sentence.
    #[must_use]
    pub fn key(&self) -> Key {
        match self {
            Self::MetadataRead(_) => CommonKey::MetadataReadError.into(),
            Self::MetadataWrite(_) => CommonKey::MetadataWriteError.into(),
            Self::CoverLoad(_) => CommonKey::CoverLoadError.into(),
            Self::Loudness(_) => CommonKey::LoudnessError.into(),
            Self::Fidelity(_) => CommonKey::FidelityError.into(),
            Self::Fingerprint(_) => CommonKey::FingerprintError.into(),
            Self::Io(_) => CommonKey::IoError.into(),
        }
    }

    /// The opaque third-party detail, never translated.
    #[must_use]
    pub fn detail(&self) -> &str {
        match self {
            Self::MetadataRead(detail)
            | Self::MetadataWrite(detail)
            | Self::CoverLoad(detail)
            | Self::Loudness(detail)
            | Self::Fidelity(detail)
            | Self::Fingerprint(detail)
            | Self::Io(detail) => detail,
        }
    }

    /// The keyed sentence plus this failure's opaque detail.
    #[must_use]
    pub fn to_detail(&self) -> DetailMessage {
        DetailMessage::new(self.key(), self.detail())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_variant_carries_its_key_detail_and_unchanged_english_display() {
        let cases = [
            (
                LibraryError::MetadataRead("decoder text".to_owned()),
                CommonKey::MetadataReadError,
                "Metadata read error: decoder text",
            ),
            (
                LibraryError::MetadataWrite("permission denied".to_owned()),
                CommonKey::MetadataWriteError,
                "Failed to write tags: permission denied",
            ),
            (
                LibraryError::CoverLoad("bad image".to_owned()),
                CommonKey::CoverLoadError,
                "Cover load error: bad image",
            ),
            (
                LibraryError::Loudness("silence".to_owned()),
                CommonKey::LoudnessError,
                "Loudness measurement error: silence",
            ),
            (
                LibraryError::Fidelity("bad frame".to_owned()),
                CommonKey::FidelityError,
                "Fidelity error: bad frame",
            ),
            (
                LibraryError::Fingerprint("too short".to_owned()),
                CommonKey::FingerprintError,
                "Fingerprint error: too short",
            ),
            (
                LibraryError::Io("disk gone".to_owned()),
                CommonKey::IoError,
                "IO error: disk gone",
            ),
        ];
        for (error, key, display) in cases {
            assert_eq!(error.key(), Key::Common(key));
            assert_eq!(error.to_detail(), DetailMessage::new(key, error.detail()));
            assert_eq!(error.to_string(), display);
        }
    }
}
