//! The time-readout grammar: every clock, position or length the app shows
//! in one module, so one readout can never disagree with another.
//! Three formats, two rules: a live position rounds, a length truncates.
//!
//! - [`clock`] is the live position (`3:21`, `0:09`), rounded to the
//!   nearest whole second, because that is what the track has reached.
//!   Minutes are unpadded because every holder is a fixed-width box with
//!   tabular digits (the seek boxes), so `0:09` → `0:10` cannot jitter.
//! - [`total`] is a known playback length, truncated with
//!   [`std::time::Duration::as_secs`] semantics: a listed length is stable
//!   and must not tick to the next second.
//! - [`duration`] applies [`total`]'s truncation to an optional tag-derived
//!   length, with the dash for an unknown track (the row cells' `None`
//!   contract).
//!
//! A total and a listed length therefore read a fractional second the same
//! way; only a live position rounds. `clock` and `total` clamp negatives to
//! zero before the cast, so a half-second seek glitch can never become a
//! huge magnitude.

/// A whole number of seconds as `m:ss`, minutes unpadded and seconds two
/// digits.
fn readout(whole: u64) -> String {
    format!("{}:{:02}", whole / 60, whole % 60)
}

/// The live position as `m:ss`, rounded to the nearest whole second.
///
/// `max(0.0)` clamps the sign before the cast, so a half-second seek glitch
/// can never round a negative into a huge magnitude.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn clock(secs: f32) -> String {
    readout(secs.max(0.0).round() as u64)
}

/// A known playback length as `m:ss` ([`std::time::Duration::as_secs`]
/// semantics): truncates, because a total is stable and must not round up
/// to the next second.
///
/// `max(0.0)` clamps the sign before the cast, so a half-second seek glitch
/// can never truncate a negative into a huge magnitude.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn total(secs: f32) -> String {
    readout(secs.max(0.0) as u64)
}

/// An optional tag-derived length as `m:ss` (truncated, like [`total`]: a
/// listed length must not round up to the next second), or `"-"` when it is
/// unknown.
#[must_use]
pub fn duration(length: Option<std::time::Duration>) -> String {
    let Some(length) = length else {
        return "-".to_owned();
    };
    readout(length.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_reads_unpadded_minutes_and_padded_seconds() {
        assert_eq!(clock(0.0), "0:00");
        assert_eq!(clock(74.4), "1:14");
        assert_eq!(clock(-3.0), "0:00");
    }

    #[test]
    fn an_unknown_length_reads_as_a_dash() {
        assert_eq!(duration(None), "-");
        assert_eq!(duration(Some(std::time::Duration::from_secs(201))), "3:21");
    }

    #[test]
    fn a_fractional_length_truncates_in_the_row_and_the_bar() {
        let length = std::time::Duration::from_secs_f32(246.9);
        assert_eq!(duration(Some(length)), "4:06");
        assert_eq!(total(246.9), "4:06");
        assert_eq!(clock(246.9), "4:07");
    }

    #[test]
    fn a_total_clamps_negatives_to_zero() {
        assert_eq!(total(-3.0), "0:00");
    }
}
