//! Audio adapters: the symphonia decoder and the cpal output, serving
//! riff-playback's [`AudioDecoder`](riff_playback::infra::ports::AudioDecoder)
//! and [`AudioOutput`](riff_playback::infra::ports::AudioOutput) ports.

pub mod audio_output;
pub mod decoder;
pub mod fidelity_analyzer;
pub mod fidelity_inspector;
pub mod fingerprinter;
pub mod loudness_analyzer;

#[cfg(feature = "deep-fidelity")]
pub mod choon_adapter;

pub use audio_output::CpalAudioOutput;
pub use decoder::SymphoniaDecoder;
pub use fidelity_analyzer::SymphoniaFidelityAnalyzer;
pub use fidelity_inspector::SymphoniaFidelityInspector;
pub use fingerprinter::{CURRENT_ALGORITHM_VERSION, ChromaprintFingerprinter};
pub use loudness_analyzer::Ebur128LoudnessAnalyzer;

#[cfg(feature = "deep-fidelity")]
pub use choon_adapter::ChoonDeepFidelityScanner;

/// Whether the build carries the deep lossless verification feature (the
/// `deep-fidelity` Cargo feature, which compiles in `choon`). A build without
/// it omits the deep phase and the Settings toggle.
#[must_use]
pub const fn deep_fidelity_available() -> bool {
    cfg!(feature = "deep-fidelity")
}

/// The deep verification scanner, when the build carries the
/// `deep-fidelity` feature; `None` otherwise. The Composition Root injects
/// this into the Fidelity Pass service so a build without the feature runs no
/// deep work.
#[allow(
    clippy::unnecessary_wraps,
    reason = "the `Option` is what a build without `deep-fidelity` returns (`None`); the feature-enabled branch always wraps `Some`"
)]
#[must_use]
pub fn deep_fidelity_scanner()
-> Option<Box<dyn riff_library::infra::ports::DeepFidelityScanner + Send + Sync>> {
    #[cfg(feature = "deep-fidelity")]
    {
        Some(Box::new(choon_adapter::ChoonDeepFidelityScanner::new()))
    }
    #[cfg(not(feature = "deep-fidelity"))]
    {
        None
    }
}
