//! The time-readout grammar: every clock, position or length the app shows
//! in one module, so the row cell, the seek readouts and the queue position
//! can never disagree. Two formats, one rule:
//!
//! - [`clock`] is minutes + unpadded seconds (`3:21`, `0:09`): the live
//!   seek readouts. Unpadded because every holder is a fixed-width box with
//!   tabular digits (the seek boxes), so `0:09` → `0:10` cannot jitter; the
//!   seconds are always two digits, so the width is one digit stable. It
//!   `.round()`s the position: the nearest whole second is what the track
//!   has reached.
//! - [`duration`] is the same `m:ss` shape over an optional tag-derived
//!   length, with the dash for an unknown track — the track row's `None`
//!   contract. It truncates ([`std::time::Duration::as_secs`]) instead of
//!   rounding, because a listed length is stable and must not tick to the
//!   next second.
//!
//! `clock` clamps negatives to zero before rounding, so a half-second seek
//! glitch can never cast into a huge magnitude.

/// Whole seconds as `m:ss`, minutes unpadded and seconds two digits, or the
/// dash when the length is unknown (the row cells' `None` contract).
/// `max(0.0)` clamps the sign before the cast, so a half-second seek glitch
/// can never truncate a negative into a huge magnitude.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn clock(secs: f32) -> String {
    let whole = secs.max(0.0).round() as u64;
    format!("{}:{:02}", whole / 60, whole % 60)
}

/// An optional tag-derived length as `m:ss` (truncated: a listed length
/// must not round up to the next second), or `"-"` when it is unknown.
#[must_use]
pub fn duration(length: Option<std::time::Duration>) -> String {
    let Some(length) = length else {
        return "-".to_owned();
    };
    let secs = length.as_secs();
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// The queue position readout: `"3/12"`, or nothing while nothing is queued
/// (the empty `0/0` the bar used to wear is a state the readout hides).
#[must_use]
pub fn queue_position(index: usize, len: usize) -> String {
    if len == 0 {
        String::new()
    } else {
        format!("{}/{}", index + 1, len)
    }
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
    fn the_queue_position_reads_only_while_queued() {
        assert_eq!(queue_position(0, 0), "");
        assert_eq!(queue_position(2, 12), "3/12");
    }
}
