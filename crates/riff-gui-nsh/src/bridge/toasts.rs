//! The toast queue: the one writer of [`UiState::toasts`](crate::bridge::state::UiState).
//!
//! A toast is a transient or sticky event's settled outcome. The queue keeps
//! at most [`tokens::TOAST_MAX`] cards,
//! refreshes an identical severity/title/body instead of stacking it, and
//! never evicts an Error for a lower severity. Lifetimes are the spec's:
//! Success and Info 5 s, Warning 8 s, Error until dismissed. Hover or
//! keyboard focus pauses the countdown and freezes the remaining time, so
//! unpausing resumes rather than expiring at the original deadline.
//!
//! Every time read is [`nsh_core::time::now`], not `std::time::Instant::now`:
//! headless tests run the pump on a manual clock, and an expiry built on the
//! system clock would never fire under `run_for`.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nsh_core::time::{Instant, now};
use riff_backend::app::events::{NoticePayload, NoticeSeverity, NoticeSource};

use crate::bridge::state::UiState;
use crate::theme::tokens;

/// One card's data. The body is the only per-toast allocation; titles are
/// registry labels.
#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub id: u64,
    pub severity: NoticeSeverity,
    pub title: &'static str,
    pub body: String,
    /// [`None`] for an Error: it stays until dismissed.
    pub expires: Option<Instant>,
    /// The pointer rests on the card.
    pub hovered: bool,
    /// A platform focus (the dismiss button) stands on the card.
    pub focused: bool,
    /// The traversal cursor stands on [`ChromeSlot::Toast`](crate::shell::ChromeSlot::Toast);
    /// it rings the newest card.
    pub cursor: bool,
    /// When the current pause began; unpausing extends `expires` by the
    /// elapsed pause.
    pub paused_at: Option<Instant>,
}

impl Toast {
    fn paused(&self) -> bool {
        self.hovered || self.focused || self.cursor
    }
}

/// The source registry: a backend notice's title. Titles name the event, not
/// the panel, and `ReplayGain` keeps its product spelling.
#[must_use]
pub fn source_title(source: NoticeSource) -> &'static str {
    match source {
        NoticeSource::Playback => "Playback error",
        NoticeSource::Scan => "Library scan",
        NoticeSource::TagEdit => "Tags",
        NoticeSource::Library => "Library",
        NoticeSource::Settings => "Settings",
        NoticeSource::System => "System",
        NoticeSource::ReplayGain => "ReplayGain",
    }
}

/// How long a severity lives. Error never expires.
#[must_use]
pub fn lifetime(severity: NoticeSeverity) -> Option<Duration> {
    match severity {
        NoticeSeverity::Success | NoticeSeverity::Info => Some(Duration::from_secs(5)),
        NoticeSeverity::Warning => Some(Duration::from_secs(8)),
        NoticeSeverity::Error => None,
    }
}

fn expiry(severity: NoticeSeverity, at: Instant) -> Option<Instant> {
    lifetime(severity).and_then(|life| at.checked_add(life))
}

/// Push into a plain vector: the dedupe/eviction rule, without signals, so
/// the queue's behavior is testable on its own.
pub fn push_into(
    toasts: &mut Vec<Toast>,
    severity: NoticeSeverity,
    title: &'static str,
    body: String,
    at: Instant,
) {
    if let Some(existing) = toasts
        .iter_mut()
        .find(|toast| toast.severity == severity && toast.title == title && toast.body == body)
    {
        existing.expires = expiry(severity, at);
        if existing.paused() {
            existing.paused_at = Some(at);
        }
        return;
    }
    if toasts.len() >= tokens::TOAST_MAX {
        // The oldest non-Error goes first. With nothing but Errors, only an
        // Error newcomer may displace the oldest; a lower-severity newcomer
        // is dropped instead.
        if let Some(index) = toasts
            .iter()
            .position(|t| t.severity != NoticeSeverity::Error)
        {
            toasts.remove(index);
        } else if severity == NoticeSeverity::Error {
            toasts.remove(0);
        } else {
            return;
        }
    }
    let id = toasts.iter().map(|toast| toast.id).max().unwrap_or(0) + 1;
    toasts.push(Toast {
        id,
        severity,
        title,
        body,
        expires: expiry(severity, at),
        hovered: false,
        focused: false,
        cursor: false,
        paused_at: None,
    });
}

/// Drop the toasts whose deadline passed; paused cards keep their place and
/// their frozen remainder.
pub fn sweep_into(toasts: &mut Vec<Toast>, at: Instant) {
    toasts.retain(|toast| {
        if toast.paused() {
            return true;
        }
        toast.expires.is_none_or(|expires| expires > at)
    });
}

/// Set one pause source and freeze or resume the remaining lifetime.
fn set_pause_flag(toast: &mut Toast, at: Instant, change: impl FnOnce(&mut Toast)) {
    let was_paused = toast.paused();
    change(toast);
    match (was_paused, toast.paused()) {
        (false, true) => toast.paused_at = Some(at),
        (true, false) => {
            if let (Some(expires), Some(paused_at)) = (toast.expires, toast.paused_at.take())
                && let Some(resumed) = expires.checked_add(at.saturating_duration_since(paused_at))
            {
                toast.expires = Some(resumed);
            }
        }
        _ => {}
    }
}

/// The queue's only write: push a settled event as a toast.
pub fn push(state: UiState, severity: NoticeSeverity, title: &'static str, body: String) {
    let at = now();
    state.toasts.update(|toasts| {
        push_into(toasts, severity, title, body, at);
    });
}

/// One backend notice's toast fields: the registry title and the body with
/// a redundant playback prefix stripped.
fn notice_parts(notice: &NoticePayload) -> (NoticeSeverity, &'static str, String) {
    let title = source_title(notice.source);
    let body = match notice.source {
        NoticeSource::Playback => notice
            .message
            .strip_prefix("Playback error: ")
            .unwrap_or(&notice.message)
            .to_owned(),
        _ => notice.message.clone(),
    };
    (notice.severity, title, body)
}

/// Route one backend notice through the all-source registry.
pub fn notice(state: UiState, notice: &NoticePayload) {
    let (severity, title, body) = notice_parts(notice);
    push(state, severity, title, body);
}

/// Dismiss one card by id.
pub fn dismiss(state: UiState, id: u64) {
    state
        .toasts
        .update(|toasts| toasts.retain(|toast| toast.id != id));
}

/// Dismiss the newest card: the keyboard slot's action.
pub fn dismiss_newest(state: UiState) {
    let newest = state.toasts.get_untracked().last().map(|toast| toast.id);
    if let Some(id) = newest {
        dismiss(state, id);
    }
}

fn edit(state: UiState, id: u64, change: impl FnOnce(&mut Toast, Instant)) {
    let at = now();
    state.toasts.update(|toasts| {
        if let Some(toast) = toasts.iter_mut().find(|toast| toast.id == id) {
            change(toast, at);
        }
    });
}

/// Pause or resume a card from the pointer.
pub fn set_hovered(state: UiState, id: u64, hovered: bool) {
    edit(state, id, |toast, at| {
        set_pause_flag(toast, at, |toast| toast.hovered = hovered);
    });
}

/// Pause or resume a card from a platform focus (its dismiss button).
pub fn set_focused(state: UiState, id: u64, focused: bool) {
    edit(state, id, |toast, at| {
        set_pause_flag(toast, at, |toast| toast.focused = focused);
    });
}

/// Move the traversal cursor's pause to `id` (`None` clears it). Writes only
/// when the flag really moved: the shell effect observes the queue and this
/// setter, so an unconditional write would retrigger it forever.
pub fn set_cursor(state: UiState, id: Option<u64>) {
    let current = state.toasts.get_untracked();
    if current
        .iter()
        .all(|toast| toast.cursor == (Some(toast.id) == id))
    {
        return;
    }
    let at = now();
    state.toasts.update(|toasts| {
        for toast in toasts {
            let cursor = Some(toast.id) == id;
            if toast.cursor != cursor {
                set_pause_flag(toast, at, |toast| toast.cursor = cursor);
            }
        }
    });
}

/// Pause or resume a card regardless of source. Convenience for callers
/// that own only one pause signal; the view uses the source-specific
/// setters so hover and focus compose.
pub fn set_paused(state: UiState, id: u64, paused: bool) {
    edit(state, id, |toast, at| {
        set_pause_flag(toast, at, |toast| {
            toast.hovered = paused;
            toast.focused = paused;
        });
    });
}

/// The pump's 16 ms expiry pass. A no-op write on an empty stack and on an
/// unchanged vector, so the signal only notifies when a card really left.
pub fn sweep(state: UiState, at: Instant) {
    let expired = state.toasts.with_untracked(|toasts| {
        toasts
            .iter()
            .any(|toast| !toast.paused() && toast.expires.is_some_and(|expires| expires <= at))
    });
    if !expired {
        return;
    }
    let mut next = state.toasts.get_untracked();
    sweep_into(&mut next, at);
    state.toasts.set(next);
}

/// One settled outcome the pump turns into a toast through the queue's one
/// writer. The title is a registry label, so it stays static.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ToastEvent {
    pub(crate) severity: NoticeSeverity,
    pub(crate) title: &'static str,
    pub(crate) body: String,
}

impl ToastEvent {
    pub(crate) fn emit(self, state: UiState) {
        push(state, self.severity, self.title, self.body);
    }
}

/// A wall-clock stamp as Unix milliseconds. A pre-epoch stamp reads as 0, so
/// the coarse label clamps rather than panicking.
pub(crate) fn system_millis(at: SystemTime) -> f64 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64() * 1000.0)
}

/// The titlebar's coarse relative age: "just now", minutes, hours, days,
/// then a UTC `YYYY-MM-DD`. A stamp ahead of the clock (the clock moved
/// back) clamps to "just now" instead of panicking on the negative elapsed
/// time.
// The elapsed time is checked non-negative and below each threshold before
// the unit count is taken, so the truncating cast is the intended floor; a
// fractional millisecond is meaningless in a wall-clock stamp.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn coarse_age(now_ms: f64, stamp_ms: f64) -> String {
    let elapsed = now_ms - stamp_ms;
    if !elapsed.is_finite() || elapsed < 60_000.0 {
        return "just now".to_owned();
    }
    if elapsed < 3_600_000.0 {
        return format!("{} min ago", (elapsed / 60_000.0) as u64);
    }
    if elapsed < 86_400_000.0 {
        return format!("{} hr ago", (elapsed / 3_600_000.0) as u64);
    }
    if elapsed < 604_800_000.0 {
        let days = (elapsed / 86_400_000.0) as u64;
        return if days == 1 {
            "1 day ago".to_owned()
        } else {
            format!("{days} days ago")
        };
    }
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(stamp_ms as i64).map_or_else(
        || "just now".to_owned(),
        |at| at.format("%Y-%m-%d").to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(offset: u64) -> Instant {
        thread_local! {
            static BASE: Instant = Instant::now();
        }
        BASE.with(|base| *base + Duration::from_secs(offset))
    }

    fn notice_of(severity: NoticeSeverity, source: NoticeSource, message: &str) -> NoticePayload {
        NoticePayload {
            severity,
            source,
            message: message.to_owned(),
        }
    }

    fn titles(toasts: &[Toast]) -> Vec<(&'static str, &str)> {
        toasts
            .iter()
            .map(|toast| (toast.title, toast.body.as_str()))
            .collect()
    }

    #[test]
    fn every_notice_source_has_a_title() {
        for (source, title) in [
            (NoticeSource::Playback, "Playback error"),
            (NoticeSource::Scan, "Library scan"),
            (NoticeSource::TagEdit, "Tags"),
            (NoticeSource::Library, "Library"),
            (NoticeSource::Settings, "Settings"),
            (NoticeSource::System, "System"),
            (NoticeSource::ReplayGain, "ReplayGain"),
        ] {
            assert_eq!(source_title(source), title);
        }
    }

    #[test]
    fn severities_get_the_spec_lifetimes() {
        assert_eq!(
            lifetime(NoticeSeverity::Success),
            Some(Duration::from_secs(5))
        );
        assert_eq!(lifetime(NoticeSeverity::Info), Some(Duration::from_secs(5)));
        assert_eq!(
            lifetime(NoticeSeverity::Warning),
            Some(Duration::from_secs(8))
        );
        assert_eq!(lifetime(NoticeSeverity::Error), None);
    }

    #[test]
    fn playback_notices_strip_their_redundant_prefix() {
        let (severity, title, body) = notice_parts(&notice_of(
            NoticeSeverity::Error,
            NoticeSource::Playback,
            "Playback error: Track not found",
        ));
        assert_eq!(severity, NoticeSeverity::Error);
        assert_eq!(title, "Playback error");
        assert_eq!(body, "Track not found");
        let (_, title, body) = notice_parts(&notice_of(
            NoticeSeverity::Info,
            NoticeSource::Scan,
            "Scan finished",
        ));
        assert_eq!(title, "Library scan");
        assert_eq!(body, "Scan finished");
    }

    #[test]
    fn a_duplicate_severity_title_and_body_refreshes_in_place() {
        let mut toasts = Vec::new();
        push_into(
            &mut toasts,
            NoticeSeverity::Success,
            "Folder added",
            "music".into(),
            at(0),
        );
        let first = toasts[0].clone();
        push_into(
            &mut toasts,
            NoticeSeverity::Success,
            "Folder added",
            "music".into(),
            at(4),
        );
        assert_eq!(toasts.len(), 1);
        assert_eq!(toasts[0].id, first.id);
        assert_eq!(toasts[0].expires, Some(at(9)));
    }

    #[test]
    fn the_cap_evicts_the_oldest_non_error() {
        let mut toasts = Vec::new();
        push_into(
            &mut toasts,
            NoticeSeverity::Error,
            "Playback error",
            "a".into(),
            at(0),
        );
        push_into(
            &mut toasts,
            NoticeSeverity::Success,
            "Folder added",
            "b".into(),
            at(0),
        );
        push_into(
            &mut toasts,
            NoticeSeverity::Warning,
            "Library scan",
            "c".into(),
            at(0),
        );
        push_into(
            &mut toasts,
            NoticeSeverity::Info,
            "System",
            "d".into(),
            at(0),
        );
        assert_eq!(toasts.len(), 3);
        assert_eq!(
            titles(&toasts),
            vec![
                ("Playback error", "a"),
                ("Library scan", "c"),
                ("System", "d")
            ]
        );
    }

    #[test]
    fn all_errors_keep_an_error_newcomer_and_drop_a_lower_one() {
        let mut toasts = Vec::new();
        for body in ["a", "b", "c"] {
            push_into(
                &mut toasts,
                NoticeSeverity::Error,
                "Playback error",
                body.into(),
                at(0),
            );
        }
        push_into(
            &mut toasts,
            NoticeSeverity::Success,
            "Folder added",
            "lower".into(),
            at(0),
        );
        assert_eq!(toasts.len(), 3, "a lower-severity newcomer is dropped");
        assert!(
            toasts
                .iter()
                .all(|toast| toast.severity == NoticeSeverity::Error)
        );

        push_into(
            &mut toasts,
            NoticeSeverity::Error,
            "Playback error",
            "d".into(),
            at(0),
        );
        assert_eq!(toasts.len(), 3);
        assert_eq!(
            titles(&toasts),
            vec![
                ("Playback error", "b"),
                ("Playback error", "c"),
                ("Playback error", "d")
            ]
        );
    }

    #[test]
    fn pausing_freezes_the_remaining_lifetime() {
        let mut toast = Toast {
            id: 1,
            severity: NoticeSeverity::Success,
            title: "Folder added",
            body: "music".into(),
            expires: Some(at(5)),
            hovered: false,
            focused: false,
            cursor: false,
            paused_at: None,
        };
        set_pause_flag(&mut toast, at(3), |toast| toast.hovered = true);
        assert_eq!(toast.expires, Some(at(5)));
        assert_eq!(toast.paused_at, Some(at(3)));
        // Four seconds of hover pass; the card would have expired at 5.
        let mut toasts = vec![toast];
        sweep_into(&mut toasts, at(7));
        assert_eq!(toasts.len(), 1, "a paused card survives its deadline");
        let mut toast = toasts.pop().unwrap();
        set_pause_flag(&mut toast, at(7), |toast| toast.hovered = false);
        assert_eq!(
            toast.expires,
            Some(at(9)),
            "the 4 s pause moved the deadline"
        );
    }

    #[test]
    fn sweep_drops_expired_cards_and_keeps_paused_and_errors() {
        let mut toasts = Vec::new();
        push_into(
            &mut toasts,
            NoticeSeverity::Success,
            "Folder added",
            "gone".into(),
            at(0),
        );
        push_into(
            &mut toasts,
            NoticeSeverity::Warning,
            "Library scan",
            "paused".into(),
            at(0),
        );
        push_into(
            &mut toasts,
            NoticeSeverity::Error,
            "Playback error",
            "sticky".into(),
            at(0),
        );
        toasts[1].hovered = true;
        toasts[1].paused_at = Some(at(0));
        sweep_into(&mut toasts, at(6));
        assert_eq!(
            titles(&toasts),
            vec![("Library scan", "paused"), ("Playback error", "sticky")]
        );
        sweep_into(&mut toasts, at(60));
        assert_eq!(
            titles(&toasts),
            vec![("Library scan", "paused"), ("Playback error", "sticky")]
        );
    }

    #[test]
    fn a_coarse_age_reads_just_now_minutes_hours_days_then_a_date() {
        let minute = 60_000.0;
        let hour = 60.0 * minute;
        let day = 24.0 * hour;
        let now = 1_700_000_000_000.0;
        assert_eq!(coarse_age(now, now), "just now");
        assert_eq!(coarse_age(now, now - 59_000.0), "just now");
        assert_eq!(coarse_age(now, now - minute), "1 min ago");
        assert_eq!(coarse_age(now, now - 12.0 * minute), "12 min ago");
        assert_eq!(coarse_age(now, now - 59.0 * minute), "59 min ago");
        assert_eq!(coarse_age(now, now - hour), "1 hr ago");
        assert_eq!(coarse_age(now, now - 3.0 * hour), "3 hr ago");
        assert_eq!(coarse_age(now, now - 23.0 * hour), "23 hr ago");
        assert_eq!(coarse_age(now, now - day), "1 day ago");
        assert_eq!(coarse_age(now, now - 3.0 * day), "3 days ago");
        assert_eq!(coarse_age(now, now - 6.0 * day), "6 days ago");
        assert_eq!(coarse_age(8.0 * day, 0.0), "1970-01-01");
    }

    #[test]
    fn a_future_stamp_clamps_to_just_now() {
        assert_eq!(coarse_age(1_000.0, 5_000.0), "just now");
        assert_eq!(coarse_age(f64::NAN, 0.0), "just now");
    }
}
