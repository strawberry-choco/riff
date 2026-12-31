//! OS notification intents: the bridge's classification of a drained typed
//! notice and a settled scan outcome, and the sink the platform adapter
//! installs to show them.
//!
//! The pump emits an intent for each newly drained typed notice and each
//! manual scan outcome; it names no platform path. The intent type lives
//! beside the toast queue because both render from the same typed value. The
//! platform adapter keeps its sink role: it reads the persisted "System
//! notifications" flag and translates each intent into an OS notification.
//! A silent notification is used so a finished background job does not
//! interrupt. Scan outcomes share one notification id, so a multi-folder
//! action replaces its previous card instead of stacking one card per folder.
//!
//! The sink is engine-thread state, like the Track-menu effect registry: a
//! thread-local installed once per process by the platform adapter. A harness
//! that never installs one delivers every intent to a no-op, so a headless
//! suite that only mounts the bridge still compiles and runs.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use nsh_core::prelude::*;
use riff_backend::app::events::{NoticePayload, NoticeSeverity};
use riff_backend::app::{ScanOutcome, ScanTrigger};
use riff_backend::domain::messages::{CommonKey, Message};

use crate::bridge::UiModel;
use crate::bridge::toasts::{ToastBody, ToastEvent};
use riff_gui_model::display_path;

/// A per-process counter gives each notice notification its own id, so a
/// later notice never replaces an earlier one.
static NEXT_NOTIFICATION: AtomicU64 = AtomicU64::new(0);

/// One id for every scan result: a manual scan of several folders shows the
/// latest result instead of stacking one OS notification per folder.
const SCAN_NOTIFICATION_ID: &str = "riff-scan";

/// One OS notification the platform adapter shows: the id it is filed under,
/// its rendered title and body, and whether it is delivered silently.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationIntent {
    /// The id the OS notification is filed under — a later notification with
    /// the same id replaces an earlier one.
    pub id: String,
    /// The rendered title, in the active locale.
    pub title: String,
    /// The rendered body, in the active locale.
    pub body: String,
    /// Whether the notification is delivered without interrupting the listener.
    pub silent: bool,
}

/// The platform adapter's sink: show one intent as an OS notification. It
/// reads the persisted "System notifications" flag and gates the call on it.
pub type NotificationSink = Rc<dyn Fn(Stored<UiModel>, &NotificationIntent)>;

thread_local! {
    /// The sink the platform adapter installed at mount. Engine-thread state,
    /// like every other signal in the bridge.
    static SINK: RefCell<Option<NotificationSink>> = const { RefCell::new(None) };
}

/// Install the platform adapter's sink. Idempotent by construction: the last
/// install wins.
pub fn install(sink: NotificationSink) {
    SINK.with(|cell| *cell.borrow_mut() = Some(sink));
}

/// Hand one intent to the installed sink. A harness with no sink installed
/// delivers nothing.
pub fn deliver(model: Stored<UiModel>, intent: &NotificationIntent) {
    SINK.with(|cell| {
        if let Some(sink) = cell.borrow().as_ref() {
            sink(model, intent);
        }
    });
}

/// The typed toast event a settled scan outcome earns. Every outcome earns
/// the in-app toast; only a manual scan earns an OS notification (a watcher
/// rescan is the app's own work, not a command the listener is waiting on).
pub(crate) fn scan_outcome_event(outcome: &ScanOutcome) -> Option<ToastEvent> {
    match outcome {
        ScanOutcome::Complete {
            path, total_files, ..
        } => Some(ToastEvent {
            severity: NoticeSeverity::Success,
            title: CommonKey::ScanCompleteTitle.into(),
            body: ToastBody::Message(
                Message::plural(CommonKey::ScanCompleteBody, *total_files as u64)
                    .arg("path", display_path(path)),
            ),
        }),
        ScanOutcome::Failed { reason, .. } => Some(ToastEvent {
            severity: NoticeSeverity::Error,
            title: CommonKey::ScanFailedTitle.into(),
            body: ToastBody::Message(
                Message::new(CommonKey::ScanFailedBody).arg("reason", reason.clone()),
            ),
        }),
        ScanOutcome::Progress { .. } => None,
    }
}

/// Whether this settled outcome is a command the listener is waiting on, so
/// it also earns an OS notification.
pub(crate) fn scan_outcome_is_manual(outcome: &ScanOutcome) -> bool {
    matches!(
        outcome,
        ScanOutcome::Complete {
            trigger: ScanTrigger::Manual,
            ..
        } | ScanOutcome::Failed {
            trigger: ScanTrigger::Manual,
            ..
        }
    )
}

/// The OS notification a newly drained typed notice earns: its own id, so a
/// later notice never replaces an earlier one, rendered silently.
pub(crate) fn notice_intent(notice: &NoticePayload) -> NotificationIntent {
    let id = NEXT_NOTIFICATION.fetch_add(1, Ordering::Relaxed);
    let (_, title, body) = crate::bridge::toasts::notice_parts(notice);
    NotificationIntent {
        id: format!("riff-{id}"),
        title,
        body,
        silent: true,
    }
}

/// The OS notification a manual scan outcome earns under the shared scan id,
/// so a multi-folder action leaves one visible result rather than a stack.
pub(crate) fn scan_intent(event: &ToastEvent) -> NotificationIntent {
    let rendered = event.rendered();
    NotificationIntent {
        id: SCAN_NOTIFICATION_ID.to_owned(),
        title: rendered.title,
        body: rendered.body,
        silent: true,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn complete(trigger: ScanTrigger) -> ScanOutcome {
        ScanOutcome::Complete {
            path: PathBuf::from("music"),
            total_files: 12,
            trigger,
        }
    }

    fn failed(trigger: ScanTrigger) -> ScanOutcome {
        ScanOutcome::Failed {
            path: PathBuf::from("music"),
            reason: "disk unavailable".to_owned(),
            trigger,
        }
    }

    fn notification(outcome: &ScanOutcome) -> Option<(String, String)> {
        scan_outcome_is_manual(outcome)
            .then(|| scan_outcome_event(outcome))
            .flatten()
            .map(|event| {
                let rendered = event.rendered_in("en");
                (rendered.title, rendered.body)
            })
    }

    #[test]
    fn only_manual_scan_outcomes_earn_a_notification() {
        assert_eq!(
            notification(&complete(ScanTrigger::Manual)),
            Some(("Scan complete".to_owned(), "12 tracks in music".to_owned()))
        );
        assert_eq!(
            notification(&failed(ScanTrigger::Manual)),
            Some(("Scan failed".to_owned(), "disk unavailable".to_owned()))
        );
        assert_eq!(notification(&complete(ScanTrigger::Automatic)), None);
        assert_eq!(notification(&failed(ScanTrigger::Automatic)), None);
        assert_eq!(
            notification(&ScanOutcome::Progress {
                path: PathBuf::from("music"),
                files_found: 3,
            }),
            None
        );
    }

    #[test]
    fn a_verbatim_root_is_displayed_without_its_prefix() {
        let drive = ScanOutcome::Complete {
            path: PathBuf::from(r"\\?\C:\Music"),
            total_files: 12,
            trigger: ScanTrigger::Manual,
        };
        assert_eq!(
            notification(&drive),
            Some((
                "Scan complete".to_owned(),
                r"12 tracks in C:\Music".to_owned()
            ))
        );

        let unc = ScanOutcome::Complete {
            path: PathBuf::from(r"\\?\UNC\server\share\Music"),
            total_files: 12,
            trigger: ScanTrigger::Manual,
        };
        assert_eq!(
            notification(&unc),
            Some((
                "Scan complete".to_owned(),
                r"12 tracks in \\server\share\Music".to_owned()
            ))
        );
    }
}
