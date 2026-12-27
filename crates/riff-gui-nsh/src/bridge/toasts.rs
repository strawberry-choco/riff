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

use std::time::Duration;

use nsh_core::time::{Instant, now};
use riff_backend::app::events::{NoticePayload, NoticeSeverity, NoticeSource};
use riff_backend::domain::messages::{CommonKey, Key, Message};

use crate::bridge::state::UiState;
use crate::i18n::{tr, tr_args, tr_plural};
use crate::theme::tokens;

/// One card's data. Both text fields are rendered in the active locale at
/// push time; dedupe compares the rendered text within that locale.
#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub id: u64,
    pub severity: NoticeSeverity,
    pub title: String,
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

/// The source registry: a backend notice's title key. Titles name the event,
/// not the panel, and `ReplayGain` keeps its product spelling.
#[must_use]
pub fn source_title_key(source: NoticeSource) -> Key {
    match source {
        NoticeSource::Playback => CommonKey::SourcePlayback.into(),
        NoticeSource::Scan => CommonKey::SourceScan.into(),
        NoticeSource::TagEdit => CommonKey::SourceTagEdit.into(),
        NoticeSource::Library => CommonKey::SourceLibrary.into(),
        NoticeSource::Settings => CommonKey::SourceSettings.into(),
        NoticeSource::System => CommonKey::SourceSystem.into(),
        NoticeSource::ReplayGain => CommonKey::SourceReplayGain.into(),
        NoticeSource::Fingerprint => CommonKey::SourceFingerprint.into(),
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
    title: impl Into<String>,
    body: impl Into<String>,
    at: Instant,
) {
    let title = title.into();
    let body = body.into();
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
pub fn push(
    state: UiState,
    severity: NoticeSeverity,
    title: impl Into<String>,
    body: impl Into<String>,
) {
    let at = now();
    state.toasts.update(|toasts| {
        push_into(toasts, severity, title, body, at);
    });
}

/// One typed notice's toast title and body: the source registry title and
/// the keyed body (or opaque detail), rendered in the active locale.
pub fn notice_parts(notice: &NoticePayload) -> (NoticeSeverity, String, String) {
    let event = notice_event(notice);
    let rendered = event.rendered();
    (event.severity, rendered.title, rendered.body)
}

/// [`notice_parts`] in an explicit locale, for unit tests without a
/// reactive runtime.
#[cfg(test)]
pub(crate) fn notice_parts_in(
    locale: &str,
    notice: &NoticePayload,
) -> (NoticeSeverity, String, String) {
    let event = notice_event(notice);
    let rendered = event.rendered_in(locale);
    (event.severity, rendered.title, rendered.body)
}

/// The one-line sentence an OS notification shows for a typed notice.
pub fn notice_text(notice: &NoticePayload) -> String {
    match notice {
        NoticePayload::PlaybackError { message, .. } => {
            tr_args(message.key, &[("detail", message.detail.clone())])
        }
        NoticePayload::Keyed { message, .. } => message_text(message),
    }
}

/// Route one backend notice through the all-source registry.
pub fn notice(state: UiState, notice: &NoticePayload) {
    notice_event(notice).emit(state);
}

/// A typed notice as the toast/notification event shape.
fn notice_event(notice: &NoticePayload) -> ToastEvent {
    match notice {
        NoticePayload::PlaybackError {
            severity, message, ..
        } => ToastEvent {
            severity: *severity,
            title: source_title_key(NoticeSource::Playback),
            // The plain playback-error key repeats the title, so the card
            // shows the bare detail under it; any other keyed sentence (the
            // play-history notice) is the body in full.
            body: if message.key == CommonKey::PlaybackError.into() {
                ToastBody::Detail(message.detail.clone())
            } else {
                ToastBody::Message(Message::new(message.key).arg("detail", message.detail.clone()))
            },
        },
        NoticePayload::Keyed {
            severity,
            source,
            message,
        } => ToastEvent {
            severity: *severity,
            title: source_title_key(*source),
            body: ToastBody::Message(message.clone()),
        },
    }
}

/// Render one typed [`Message`] in the active locale.
#[must_use]
pub(crate) fn message_text(message: &Message) -> String {
    match message.count {
        Some(count) => tr_plural(message.key, count, &message.args),
        None => tr_args(message.key, &message.args),
    }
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

/// One piece of a toast body: a keyed message or opaque third-party detail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ToastBody {
    /// A key plus the arguments that fill its placeholders.
    Message(Message),
    /// Text that is never translated (a decoder's or OS's own message).
    Detail(String),
}

/// One settled outcome the pump turns into a toast and the platform layer
/// turns into an OS notification. Both render from this one typed value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ToastEvent {
    pub(crate) severity: NoticeSeverity,
    pub(crate) title: Key,
    pub(crate) body: ToastBody,
}

/// One typed outcome rendered for its two surfaces.
pub(crate) struct RenderedOutcome {
    pub(crate) title: String,
    pub(crate) body: String,
}

impl ToastEvent {
    /// Render the title and body in the active locale.
    pub(crate) fn rendered(&self) -> RenderedOutcome {
        RenderedOutcome {
            title: tr(self.title),
            body: match &self.body {
                ToastBody::Message(message) => message_text(message),
                ToastBody::Detail(detail) => detail.clone(),
            },
        }
    }

    /// Render the title and body in an explicit locale from the compiled
    /// dictionaries; a test seam for assertions with no reactive runtime.
    #[cfg(test)]
    pub(crate) fn rendered_in(&self, locale: &str) -> RenderedOutcome {
        RenderedOutcome {
            title: crate::i18n::tr_in(locale, self.title, &[]),
            body: match &self.body {
                ToastBody::Message(message) => match message.count {
                    Some(count) => {
                        crate::i18n::tr_plural_in(locale, message.key, count, &message.args)
                    }
                    None => crate::i18n::tr_in(locale, message.key, &message.args),
                },
                ToastBody::Detail(detail) => detail.clone(),
            },
        }
    }

    /// The one-line text an OS notification shows: `title: body`.
    pub(crate) fn notification_text(&self) -> String {
        let rendered = self.rendered();
        format!("{}: {}", rendered.title, rendered.body)
    }

    /// [`Self::notification_text`] in an explicit locale, for unit tests.
    #[cfg(test)]
    pub(crate) fn notification_text_in(&self, locale: &str) -> String {
        let rendered = self.rendered_in(locale);
        format!("{}: {}", rendered.title, rendered.body)
    }

    pub(crate) fn emit(self, state: UiState) {
        let rendered = self.rendered();
        push(state, self.severity, rendered.title, rendered.body);
    }
}

#[cfg(test)]
mod tests {
    use riff_backend::domain::messages::DetailMessage;

    use super::*;

    fn at(offset: u64) -> Instant {
        thread_local! {
            static BASE: Instant = Instant::now();
        }
        BASE.with(|base| *base + Duration::from_secs(offset))
    }

    fn notice_of(severity: NoticeSeverity, source: NoticeSource, message: &str) -> NoticePayload {
        NoticePayload::Keyed {
            severity,
            source,
            message: Message::new(CommonKey::DetailOnly).arg("detail", message),
        }
    }

    fn playback_notice(detail: &str) -> NoticePayload {
        NoticePayload::PlaybackError {
            severity: NoticeSeverity::Error,
            source: NoticeSource::Playback,
            message: DetailMessage::new(CommonKey::PlaybackError, detail),
        }
    }

    fn titles(toasts: &[Toast]) -> Vec<(&str, &str)> {
        toasts
            .iter()
            .map(|toast| (toast.title.as_str(), toast.body.as_str()))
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
            (NoticeSource::Fingerprint, "Fingerprint"),
        ] {
            assert_eq!(
                crate::i18n::tr_in("en", source_title_key(source), &[]),
                title
            );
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
    fn playback_notice_body_is_the_bare_detail_and_its_text_is_the_keyed_sentence() {
        let notice = playback_notice("Track not found");
        let (severity, title, body) = notice_parts_in("en", &notice);
        assert_eq!(severity, NoticeSeverity::Error);
        assert_eq!(title, "Playback error");
        assert_eq!(body, "Track not found");
        let event = notice_event(&notice);
        assert_eq!(event.notification_text_in("en"), format!("{title}: {body}"));

        let (_, title, body) = notice_parts_in(
            "en",
            &notice_of(NoticeSeverity::Info, NoticeSource::Scan, "Scan finished"),
        );
        assert_eq!(title, "Library scan");
        assert_eq!(body, "Scan finished");
    }

    #[test]
    fn the_play_history_notice_keeps_its_keyed_sentence() {
        let notice = NoticePayload::PlaybackError {
            severity: NoticeSeverity::Error,
            source: NoticeSource::Playback,
            message: DetailMessage::new(CommonKey::PlaybackHistoryFailed, "disk full"),
        };
        let (_, title, body) = notice_parts_in("en", &notice);
        assert_eq!(title, "Playback error");
        assert_eq!(body, "Failed to record play history: disk full");
    }

    #[test]
    fn a_duplicate_severity_title_and_body_refreshes_in_place() {
        let mut toasts = Vec::new();
        push_into(
            &mut toasts,
            NoticeSeverity::Success,
            "Folder added",
            "music",
            at(0),
        );
        let first = toasts[0].clone();
        push_into(
            &mut toasts,
            NoticeSeverity::Success,
            "Folder added",
            "music",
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
            "a",
            at(0),
        );
        push_into(
            &mut toasts,
            NoticeSeverity::Success,
            "Folder added",
            "b",
            at(0),
        );
        push_into(
            &mut toasts,
            NoticeSeverity::Warning,
            "Library scan",
            "c",
            at(0),
        );
        push_into(&mut toasts, NoticeSeverity::Info, "System", "d", at(0));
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
                body,
                at(0),
            );
        }
        push_into(
            &mut toasts,
            NoticeSeverity::Success,
            "Folder added",
            "lower",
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
            "d",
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
            title: "Folder added".to_owned(),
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
            "gone",
            at(0),
        );
        push_into(
            &mut toasts,
            NoticeSeverity::Warning,
            "Library scan",
            "paused",
            at(0),
        );
        push_into(
            &mut toasts,
            NoticeSeverity::Error,
            "Playback error",
            "sticky",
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
}
