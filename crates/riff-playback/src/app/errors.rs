use riff_persistence::messages::{CommonKey, DetailMessage, Key};
use thiserror::Error;

/// Failures raised by playback: decoding, audio output, and a track the
/// Library no longer serves.
#[derive(Error, Debug, Clone)]
pub enum PlaybackError {
    #[error("Decode error: {0}")]
    Decode(String),
    #[error("Audio output error: {0}")]
    AudioOutput(String),
    #[error("Track not found: {0}")]
    TrackNotFound(String),
}

impl PlaybackError {
    /// The translation key for this failure's user-facing sentence.
    #[must_use]
    pub fn key(&self) -> Key {
        match self {
            Self::Decode(_) => CommonKey::DecodeError.into(),
            Self::AudioOutput(_) => CommonKey::AudioOutputError.into(),
            Self::TrackNotFound(_) => CommonKey::TrackNotFound.into(),
        }
    }

    /// The opaque third-party detail, never translated.
    #[must_use]
    pub fn detail(&self) -> &str {
        match self {
            Self::Decode(detail) | Self::AudioOutput(detail) | Self::TrackNotFound(detail) => {
                detail
            }
        }
    }

    /// The keyed sentence plus this failure's opaque detail.
    #[must_use]
    pub fn to_detail(&self) -> DetailMessage {
        DetailMessage::new(self.key(), self.detail())
    }
}

/// Re-export the persistence boundary error for use in playback projections.
pub use riff_persistence::errors::StoreError;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_variant_carries_its_key_detail_and_unchanged_english_display() {
        let cases = [
            (
                PlaybackError::Decode("symphonia says no".to_owned()),
                CommonKey::DecodeError,
                "Decode error: symphonia says no",
            ),
            (
                PlaybackError::AudioOutput("device busy".to_owned()),
                CommonKey::AudioOutputError,
                "Audio output error: device busy",
            ),
            (
                PlaybackError::TrackNotFound("music/gone.flac".to_owned()),
                CommonKey::TrackNotFound,
                "Track not found: music/gone.flac",
            ),
        ];
        for (error, key, display) in cases {
            assert_eq!(error.key(), Key::Common(key));
            assert_eq!(error.to_detail(), DetailMessage::new(key, error.detail()));
            assert_eq!(error.to_string(), display);
        }
    }
}
