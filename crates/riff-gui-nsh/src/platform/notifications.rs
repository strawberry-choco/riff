//! OS notifications for background work, through nsh's notification service.
//!
//! The pump calls [`notify`] for each newly drained typed notice and
//! [`notify_scan`] for each manual scan outcome. The persisted "System
//! notifications" flag gates every call and routes a manual scan success to
//! the OS instead of the in-app toast; failures keep both. A silent
//! notification is used so a finished background job does not interrupt.
//! Scan outcomes share one notification id, so a multi-folder action replaces
//! its previous card instead of stacking one card per folder.
//!
//! `show_notification` is a no-op where the platform cannot show one, so no
//! OS check is needed.

use std::sync::atomic::{AtomicU64, Ordering};

use nsh_core::notifications::Notification;
use nsh_core::prelude::*;
use riff_backend::app::events::{NoticePayload, NoticeSeverity};
use riff_backend::app::{MutexExt, ScanOutcome, ScanTrigger};
use riff_backend::domain::messages::{CommonKey, Message};

use crate::bridge::UiModel;
use crate::bridge::toasts::{ToastBody, ToastEvent};

/// A per-process counter gives each notice notification its own id, so a
/// later notice never replaces an earlier one.
static NEXT_NOTIFICATION: AtomicU64 = AtomicU64::new(0);

/// One id for every scan result: a manual scan of several folders shows the
/// latest result instead of stacking one OS notification per folder.
const SCAN_NOTIFICATION_ID: &str = "riff-scan";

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
                Message::new(CommonKey::ScanCompleteBody)
                    .arg("tracks", total_files.to_string())
                    .arg("path", path.display().to_string()),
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

#[cfg(test)]
/// The English one-line text a manual scan's OS notification shows, rendered
/// from the same event the in-app toast uses. Unit tests have no reactive
/// locale, so this pins the `en` dictionary explicitly.
pub(crate) fn scan_outcome_message(outcome: &ScanOutcome) -> Option<String> {
    scan_outcome_is_manual(outcome)
        .then(|| scan_outcome_event(outcome))
        .flatten()
        .map(|event| event.notification_text_in("en"))
}

/// Show one OS notification when the persisted flag is on. Silent, so a
/// finished background job does not interrupt.
pub(crate) fn notify(model: Stored<UiModel>, notice: &NoticePayload) {
    let id = NEXT_NOTIFICATION.fetch_add(1, Ordering::Relaxed);
    show(
        model,
        format!("riff-{id}"),
        &crate::bridge::toasts::notice_text(notice),
    );
}

/// Show one manual scan's OS notification under the shared scan id, so a
/// multi-folder action leaves one visible result rather than a stack.
pub(crate) fn notify_scan(model: Stored<UiModel>, event: &ToastEvent) {
    show(
        model,
        SCAN_NOTIFICATION_ID.to_owned(),
        &event.notification_text(),
    );
}

fn show(model: Stored<UiModel>, id: String, message: &str) {
    let enabled = model.with(|m| m.rt.library.lock_or_recover().ui_flags.system_notifications);
    if !enabled {
        return;
    }
    drop(show_notification(
        Notification::new(id, crate::APP_NAME, message.to_owned()).silent(true),
    ));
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

    #[test]
    fn only_manual_scan_outcomes_earn_a_notification() {
        assert_eq!(
            scan_outcome_message(&complete(ScanTrigger::Manual)).as_deref(),
            Some("Scan complete: 12 tracks in music")
        );
        assert_eq!(
            scan_outcome_message(&failed(ScanTrigger::Manual)).as_deref(),
            Some("Scan failed: disk unavailable")
        );
        assert_eq!(
            scan_outcome_message(&complete(ScanTrigger::Automatic)),
            None
        );
        assert_eq!(scan_outcome_message(&failed(ScanTrigger::Automatic)), None);
        assert_eq!(
            scan_outcome_message(&ScanOutcome::Progress {
                path: PathBuf::from("music"),
                files_found: 3,
            }),
            None
        );
    }

    #[test]
    fn a_manual_scan_notification_reads_exactly_as_its_toast() {
        for outcome in [complete(ScanTrigger::Manual), failed(ScanTrigger::Manual)] {
            let event = scan_outcome_event(&outcome).expect("manual scan earns an event");
            let rendered = event.rendered_in("en");
            assert_eq!(
                scan_outcome_message(&outcome).expect("manual scan earns a notification"),
                format!("{}: {}", rendered.title, rendered.body),
            );
        }
    }
}
