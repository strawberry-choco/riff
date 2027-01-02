//! The deep lossless verification adapter over `choon`.
//!
//! `choon` is an MPL-2.0 crate; it is used unmodified. This file is the one
//! place riff names it, so the file-level copyleft boundary is explicit and
//! nothing in `choon` reaches the rest of the crate. The adapter implements
//! riff-library's [`DeepFidelityScanner`] port: it maps choon's deadline,
//! cancellation, and progress hooks onto the riff `CancelToken`, an optional
//! wall-clock deadline, and a thousandths progress callback, and maps choon's
//! verdict onto riff's own [`DeepFidelityOutcome`] vocabulary. No choon
//! wording, score, probability, or confidence crosses this boundary.
//!
//! The scanner opens one file read-only and touches nothing else: no
//! Application Store, no session, no tag, no audio write.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::time::Instant;

use riff_library::app::errors::LibraryError;
use riff_library::infra::ports::{
    DeepEvidence, DeepFidelityScanner, DeepScanOptions, DeepScanResult,
};
use riff_persistence::fidelity::DeepFidelityOutcome;

/// The deep verification scanner over `choon::measure`.
pub struct ChoonDeepFidelityScanner;

impl ChoonDeepFidelityScanner {
    /// Build one scanner. It carries no state: each `scan` is one
    /// `choon::measure` call.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Default for ChoonDeepFidelityScanner {
    fn default() -> Self {
        Self::new()
    }
}

impl DeepFidelityScanner for ChoonDeepFidelityScanner {
    fn scan(
        &self,
        path: &Path,
        options: DeepScanOptions<'_>,
    ) -> Result<DeepScanResult, LibraryError> {
        // Report the start of the work before choon is called; the scan
        // itself reports its own thousandths through the progress atomic.
        (options.progress)(0);
        let settings = build_settings(&options);
        let measured = choon::measure(path, &settings).map_err(|error| map_error(path, &error))?;
        // Report the end of the work once choon has returned.
        (options.progress)(1_000);
        let reading = measured.read(&choon::ReadingThresholds::default());
        Ok(DeepScanResult {
            outcome: map_verdict(reading.verdict),
            evidence: DeepEvidence {
                cutoff_hz: reading.cutoff_hz,
                grid_found: reading.grid.is_some(),
            },
        })
    }
}

/// Build the choon settings from one scan's riff options: the shared cancel
/// token as the cancel check, the optional deadline as `Instant::now() +
/// duration`, and a progress atomic choon reports its thousandths to.
fn build_settings(options: &DeepScanOptions<'_>) -> choon::Settings {
    let cancel = options.cancel.clone();
    let progress = Arc::new(AtomicU32::new(0));
    let deadline = options.deadline.map(|duration| Instant::now() + duration);
    choon::Settings {
        coverage: choon::Coverage::default(),
        deadline,
        progress: Some(Arc::clone(&progress)),
        canceled: Some(Arc::new(move || cancel.is_cancelled())),
        thresholds: choon::MeasureThresholds::default(),
    }
}

/// Map a choon error onto riff's typed failure: a [`LibraryError::Fidelity`]
/// carrying the path and a reason in riff's own terms. No choon wording
/// crosses into the `LibraryError`.
fn map_error(path: &Path, error: &choon::Error) -> LibraryError {
    let kind = match error {
        choon::Error::Canceled => "cancelled",
        choon::Error::OutOfTime => "deadline reached",
        choon::Error::Open(_) => "could not open the file",
        choon::Error::NotAudio(_) => "not recognized as audio",
        choon::Error::Unsupported(_) => "unsupported audio",
        choon::Error::Panicked => "analyzer failure",
    };
    LibraryError::Fidelity(format!("{}: {kind}", path.display()))
}

/// Map choon's verdict onto riff's typed deep outcome. The mapping is fixed
/// by the spec: `LikelyTranscode` → `LikelyTranscode`, `MixedSources` →
/// `MixedSources`, `PossiblyLossy` → `PossiblyLossy`, `Consistent` →
/// `Consistent`, and `Inconclusive` → `Inconclusive`.
fn map_verdict(verdict: choon::Verdict) -> DeepFidelityOutcome {
    match verdict {
        choon::Verdict::Consistent => DeepFidelityOutcome::Consistent,
        choon::Verdict::LikelyTranscode => DeepFidelityOutcome::LikelyTranscode,
        choon::Verdict::MixedSources => DeepFidelityOutcome::MixedSources,
        choon::Verdict::PossiblyLossy => DeepFidelityOutcome::PossiblyLossy,
        choon::Verdict::Inconclusive => DeepFidelityOutcome::Inconclusive,
    }
}
