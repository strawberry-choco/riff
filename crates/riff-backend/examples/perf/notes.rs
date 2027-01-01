//! `peak_rss` note formatting for cases that record process peak RSS.
//!
//! `duplicates.match` writes `peak_rss=` from the process working-set
//! snapshot, formatting bytes through [`crate::model::format_bytes`] and
//! falling back to the literal `unknown` when the platform reports none. New
//! cases append the same `key=value` pair through this helper so their notes
//! stay byte-for-byte consistent with the existing suite.
//!
//! Shared prefactor for the new Fidelity/fingerprint tickets; until those
//! cases land, only this module's tests use it.
#![allow(dead_code)]

use crate::model::format_bytes;
use crate::resources::peak_working_set_bytes;

/// The `peak_rss=` note value for a snapshot: the platform bytes formatted by
/// [`format_bytes`], or `unknown` when the platform reports none.
#[must_use]
pub fn peak_rss_value(bytes: Option<u64>) -> String {
    bytes.map_or_else(|| "unknown".to_string(), format_bytes)
}

/// The `peak_rss=<value>` note pair, exactly as `duplicates.match` appends it.
#[must_use]
pub fn peak_rss_note(bytes: Option<u64>) -> String {
    format!("peak_rss={}", peak_rss_value(bytes))
}

/// Capture this process's peak working set and format the `peak_rss=<value>`
/// note pair. The snapshot is the process peak, so notes must not claim
/// per-trial isolation.
#[must_use]
pub fn peak_rss() -> String {
    peak_rss_note(peak_working_set_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes_like_the_existing_duplicate_notes() {
        assert_eq!(peak_rss_value(None), "unknown");
        assert_eq!(peak_rss_note(None), "peak_rss=unknown");
        assert_eq!(peak_rss_note(Some(0)), "peak_rss=0B");
        assert_eq!(peak_rss_note(Some(512)), "peak_rss=512B");
        assert_eq!(peak_rss_note(Some(1_536)), "peak_rss=1.5K");
        assert_eq!(peak_rss_note(Some(2 * 1024 * 1024)), "peak_rss=2.0M");
        assert_eq!(peak_rss_note(Some(1_536 * 1024 * 1024)), "peak_rss=1.50G");
    }

    #[test]
    fn capture_helper_uses_the_process_snapshot() {
        let note = peak_rss();
        assert!(note.starts_with("peak_rss="));
        assert_eq!(note, peak_rss_note(peak_working_set_bytes()));
    }
}
