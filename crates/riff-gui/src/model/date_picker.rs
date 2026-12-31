//! The date and duration value helpers for the rule editor's draft: the
//! Smart Playlist draft vocabulary's value half.
//!
//! Two kinds of answer live here, both deliberately lossless:
//!
//! - **A date** is a zone-less [`CivilDateTime`] with whole seconds. The
//!   editor's date picker hands one back, and [`parse_civil`] reads the
//!   `YYYY-MM-DD[ HH:MM[:SS]]` text shape with the egui editor's storable
//!   range (a four-digit year, a real month and day, a real time).
//! - **A duration** is whole seconds split into the three wells a listener
//!   types into, and merged back with checked `u64` arithmetic. The wells show
//!   no fraction at all; the editor keeps an untouched stored value's exact
//!   milliseconds in the draft beside them, so opening and saving a list
//!   never rewrites a value the listener did not edit.

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use riff_backend::domain::CivilDateTime;
use riff_backend::domain::messages::SmartKey;

use super::rules::UNREADABLE_VALUE;

/// A `YYYY-MM-DD[ HH:MM[:SS]]` wall-clock value, checked against the range
/// the store's text shape can mean.
///
/// The draft's parse half of [`format_civil`]; the editor only formats, so
/// production code names it through no call site.
pub fn parse_civil(text: &str) -> Result<CivilDateTime, SmartKey> {
    let text = text.trim();
    let (date, time) = text.split_once(' ').unwrap_or((text, ""));
    let mut date_parts = date.split('-');
    let year: i32 = date_parts
        .next()
        .ok_or(UNREADABLE_VALUE)?
        .parse()
        .map_err(|_| UNREADABLE_VALUE)?;
    let month: u8 = date_parts
        .next()
        .ok_or(UNREADABLE_VALUE)?
        .parse()
        .map_err(|_| UNREADABLE_VALUE)?;
    let day: u8 = date_parts
        .next()
        .ok_or(UNREADABLE_VALUE)?
        .parse()
        .map_err(|_| UNREADABLE_VALUE)?;
    if date_parts.next().is_some() || !civil_day_is_real(year, month, day) {
        return Err(UNREADABLE_VALUE);
    }
    let (hour, minute, second) = if time.is_empty() {
        (0, 0, 0)
    } else {
        let mut time_parts = time.split(':');
        let hour: u8 = time_parts
            .next()
            .ok_or(UNREADABLE_VALUE)?
            .parse()
            .map_err(|_| UNREADABLE_VALUE)?;
        let minute: u8 = time_parts
            .next()
            .ok_or(UNREADABLE_VALUE)?
            .parse()
            .map_err(|_| UNREADABLE_VALUE)?;
        let second: u8 = time_parts
            .next()
            .map_or(Ok(0), str::parse)
            .map_err(|_| UNREADABLE_VALUE)?;
        if time_parts.next().is_some() || hour > 23 || minute > 59 || second > 59 {
            return Err(UNREADABLE_VALUE);
        }
        (hour, minute, second)
    };
    Ok(CivilDateTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
    })
}

/// The stored form the rule row shows, whole seconds included.
#[must_use]
pub fn format_civil(at: CivilDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        at.year, at.month, at.day, at.hour, at.minute, at.second
    )
}

/// Whether a day is inside the range the store's text shape can mean: four
/// digits of year, a real month, and a day that exists in that month.
fn civil_day_is_real(year: i32, month: u8, day: u8) -> bool {
    (0..=9999).contains(&year)
        && (1..=12).contains(&month)
        && day >= 1
        && day <= days_in_month(year, month)
}

/// The date picker's calendar day, or `None` for a value outside its range.
#[must_use]
pub fn to_naive(at: CivilDateTime) -> Option<NaiveDate> {
    if !civil_day_is_real(at.year, at.month, at.day) {
        return None;
    }
    NaiveDate::from_ymd_opt(at.year, u32::from(at.month), u32::from(at.day))
}

/// A picked date and time as the stored zone-less stamp, or `None` when its
/// parts fall outside the storable range.
#[must_use]
pub fn from_naive(picked: NaiveDateTime) -> Option<CivilDateTime> {
    let date = picked.date();
    let year = date.year();
    let month = u8::try_from(date.month()).ok()?;
    let day = u8::try_from(date.day()).ok()?;
    let time = picked.time();
    let hour = u8::try_from(time.hour()).ok()?;
    let minute = u8::try_from(time.minute()).ok()?;
    let second = u8::try_from(time.second()).ok()?;
    let at = CivilDateTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
    };
    civil_day_is_real(year, month, day).then_some(at)
}

/// One duration box: empty, a whole number of milliseconds, or not a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Boxed {
    /// The box is empty.
    Empty,
    /// The box spelled a number, in milliseconds.
    Parsed(u64),
    /// The box spelled something that is not this kind of number.
    Invalid,
}

/// The duration's three boxes merged into one whole-millisecond value.
///
/// Integer arithmetic only, and only ever checked: 1 hour is `3_600_000` ms,
/// so a merged value that survives `checked_mul` is exactly representable —
/// and a huge one refuses rather than wrapping into a wrong Rule. Every box is
/// whole digits (the seconds box refuses a fraction), so what the wells spell
/// is always a whole number of seconds. An empty box reads as zero (a listener
/// typing `30` into minutes means half an hour); three empty boxes are no
/// value at all.
#[must_use]
pub fn merge_millis(hours: &str, minutes: &str, seconds: &str) -> Boxed {
    let (hours, minutes, seconds) = (
        parse_whole(hours),
        parse_whole(minutes),
        parse_seconds(seconds),
    );
    if matches!(hours, Boxed::Invalid)
        || matches!(minutes, Boxed::Invalid)
        || matches!(seconds, Boxed::Invalid)
    {
        return Boxed::Invalid;
    }
    if matches!(hours, Boxed::Empty)
        && matches!(minutes, Boxed::Empty)
        && matches!(seconds, Boxed::Empty)
    {
        return Boxed::Empty;
    }
    let mut total = 0_u64;
    if let Boxed::Parsed(value) = hours {
        let Some(next) = value
            .checked_mul(3_600_000)
            .and_then(|base| base.checked_add(total))
        else {
            return Boxed::Invalid;
        };
        total = next;
    }
    if let Boxed::Parsed(value) = minutes {
        let Some(next) = value
            .checked_mul(60_000)
            .and_then(|base| base.checked_add(total))
        else {
            return Boxed::Invalid;
        };
        total = next;
    }
    // `parse_seconds` answers in milliseconds, in whole seconds.
    if let Boxed::Parsed(value) = seconds {
        let Some(next) = total.checked_add(value) else {
            return Boxed::Invalid;
        };
        total = next;
    }
    Boxed::Parsed(total)
}

/// One whole-number duration box.
fn parse_whole(text: &str) -> Boxed {
    let text = text.trim();
    if text.is_empty() {
        return Boxed::Empty;
    }
    text.parse::<u64>().map_or(Boxed::Invalid, Boxed::Parsed)
}

/// One seconds box, in whole seconds. A fraction is refused rather than
/// rounded: the wells a listener types into are whole seconds, and the editor
/// keeps an untouched stored value's milliseconds in the draft instead of
/// showing them.
fn parse_seconds(text: &str) -> Boxed {
    match parse_whole(text) {
        Boxed::Parsed(value) => value
            .checked_mul(1_000)
            .map_or(Boxed::Invalid, Boxed::Parsed),
        other => other,
    }
}

/// The three boxes a stored millisecond count spells, in whole seconds
/// (floor). A value loaded from the store keeps its exact milliseconds in the
/// draft beside these wells, so the floor never rewrites a value the listener
/// did not touch.
#[must_use]
pub fn split_millis(millis: u64) -> (String, String, String) {
    let hours = millis / 3_600_000;
    let rest = millis % 3_600_000;
    let minutes = rest / 60_000;
    let rest = rest % 60_000;
    let seconds = rest / 1_000;
    (hours.to_string(), minutes.to_string(), seconds.to_string())
}

/// The machine's current day, as UTC (std carries no zone database; a
/// day-granular rule is insensitive to the difference for the use it serves).
#[must_use]
pub fn today() -> CivilDateTime {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs() / 86_400).unwrap_or(0)
        });
    let (year, month, day) = civil_from_days(days);
    CivilDateTime {
        year,
        month,
        day,
        hour: 0,
        minute: 0,
        second: 0,
    }
}

/// The current day as the date picker's calendar day, for its "Today" preset.
#[must_use]
pub fn today_preset() -> Option<NaiveDate> {
    to_naive(today())
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        _ => 28,
    }
}

fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Hinnant's days-from-civil inverse, valid for the proleptic Gregorian
/// calendar.
fn civil_from_days(days: i64) -> (i32, u8, u8) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = u64::try_from(z - era * 146_097).unwrap_or(0);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = i64::try_from(yoe).unwrap_or(0) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (
        i32::try_from(year).unwrap_or(1970),
        u8::try_from(m).unwrap_or(1),
        u8::try_from(d).unwrap_or(1),
    )
}

/// A civil day and time as the picker's `NaiveDateTime`.
#[must_use]
pub fn to_naive_date_time(at: CivilDateTime) -> Option<NaiveDateTime> {
    let date = to_naive(at)?;
    let time = NaiveTime::from_hms_opt(
        u32::from(at.hour),
        u32::from(at.minute),
        u32::from(at.second),
    )?;
    Some(date.and_time(time))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_round_trips_with_its_seconds() {
        let at = parse_civil("2024-03-05 07:08:09").expect("a civil time parses");
        assert_eq!(format_civil(at), "2024-03-05 07:08:09");
        assert_eq!(
            parse_civil("2024-03-05 07:08"),
            Ok(CivilDateTime { second: 0, ..at })
        );
        let day = parse_civil("2024-02-29").expect("a leap day");
        assert_eq!((day.hour, day.minute, day.second), (0, 0, 0));
        assert!(parse_civil("2023-02-29").is_err(), "not a leap day");
        assert!(parse_civil("2024-13-01").is_err());
        assert!(parse_civil("2024-04-31").is_err(), "April has thirty days");
        assert!(parse_civil("-1-01-01").is_err(), "a year starts at zero");
        assert!(parse_civil("10000-01-01").is_err(), "four digits at most");
        assert!(parse_civil("2024-01-01 24:00").is_err());
        assert!(parse_civil("2024-01-01 00:60").is_err());
        assert!(parse_civil("2024-01-01 00:00:60").is_err());
    }

    #[test]
    fn a_picked_date_and_time_round_trips_through_the_picker() {
        let at = CivilDateTime {
            year: 2026,
            month: 10,
            day: 28,
            hour: 9,
            minute: 30,
            second: 15,
        };
        let picked = to_naive_date_time(at).expect("a storable stamp is a picker value");
        assert_eq!(from_naive(picked), Some(at));
        assert_eq!(
            picked.format("%Y-%m-%d %H:%M:%S").to_string(),
            "2026-10-28 09:30:15"
        );
    }

    #[test]
    fn a_duration_round_trips_through_whole_second_wells() {
        for millis in [
            0_u64,
            999,
            1_000,
            3_723_456,
            45,
            59_999,
            3_600_000,
            u64::from(u32::MAX) * 1_000,
        ] {
            let (hours, minutes, seconds) = split_millis(millis);
            // The wells show whole seconds, so the merge answers the floor.
            let whole_seconds = millis / 1_000 * 1_000;
            assert_eq!(
                merge_millis(&hours, &minutes, &seconds),
                Boxed::Parsed(whole_seconds),
                "{millis} ms through {hours}:{minutes}:{seconds}"
            );
        }
        assert_eq!(
            split_millis(3_723_456),
            ("1".to_owned(), "2".to_owned(), "3".to_owned())
        );
    }

    #[test]
    fn a_seconds_well_takes_whole_seconds_only() {
        assert_eq!(merge_millis("", "", "30"), Boxed::Parsed(30_000));
        assert_eq!(merge_millis("", "", "1.5"), Boxed::Invalid);
        assert_eq!(merge_millis("", "", ".25"), Boxed::Invalid);
        assert_eq!(merge_millis("", "", "1.0005"), Boxed::Invalid);
        assert_eq!(merge_millis("", "30", ""), Boxed::Parsed(1_800_000));
        assert_eq!(merge_millis("", "", ""), Boxed::Empty);
        assert_eq!(merge_millis("x", "", ""), Boxed::Invalid);
    }

    #[test]
    fn a_duration_outside_the_whole_millisecond_range_refuses() {
        for (hours, minutes, seconds) in [
            ("0", "0", "1."),
            ("0", "0", "1.0005"),
            ("0", "0", "-1"),
            ("0", "-1", "0"),
            ("0", "0", "abc"),
            ("18446744073709", "0", "0"),
        ] {
            assert_eq!(
                merge_millis(hours, minutes, seconds),
                Boxed::Invalid,
                "{hours}:{minutes}:{seconds} cannot be a whole-millisecond duration"
            );
        }
    }

    #[test]
    fn a_time_outside_the_storable_range_has_no_picker_value() {
        let at = |year, month, day, hour, minute, second| CivilDateTime {
            year,
            month,
            day,
            hour,
            minute,
            second,
        };
        assert!(to_naive_date_time(at(10000, 1, 1, 0, 0, 0)).is_none());
        assert!(to_naive_date_time(at(2024, 13, 1, 0, 0, 0)).is_none());
        assert!(to_naive_date_time(at(2024, 1, 1, 24, 0, 0)).is_none());
        assert!(to_naive_date_time(at(2024, 1, 1, 0, 60, 0)).is_none());
    }

    #[test]
    fn today_is_a_real_day() {
        let day = today();
        assert!(day.year >= 2024);
        assert!((1..=12).contains(&day.month));
        assert!(today_preset().is_some());
    }
}
