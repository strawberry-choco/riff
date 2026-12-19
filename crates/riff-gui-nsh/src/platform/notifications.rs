//! OS notifications for background work, through nsh's notification service.
//!
//! The pump calls [`notify`] for each newly drained typed notice and for each
//! manual scan outcome. The persisted "System notifications" flag gates every
//! call. A silent notification is used so a finished background job does not
//! interrupt.
//!
//! `show_notification` is a no-op where the platform cannot show one, so no
//! OS check is needed.

use std::sync::atomic::{AtomicU64, Ordering};

use nsh_core::notifications::Notification;
use nsh_core::prelude::*;
use riff_backend::app::{MutexExt, ScanOutcome, ScanTrigger};

use crate::bridge::UiModel;

/// A per-process counter gives each notification its own id, so a later
/// message never replaces an earlier one.
static NEXT_NOTIFICATION: AtomicU64 = AtomicU64::new(0);

/// The OS notification a manual scan's settled outcome earns. A watcher
/// rescan stays silent: it is the app's own work, not a command the listener
/// is waiting on.
pub(crate) fn scan_outcome_message(outcome: &ScanOutcome) -> Option<String> {
    match outcome {
        ScanOutcome::Complete {
            path,
            total_files,
            trigger: ScanTrigger::Manual,
        } => Some(format!(
            "Scan complete: {total_files} tracks in {}",
            path.display()
        )),
        ScanOutcome::Failed {
            reason,
            trigger: ScanTrigger::Manual,
            ..
        } => Some(format!("Scan failed: {reason}")),
        _ => None,
    }
}

/// Show one OS notification when the persisted flag is on. Silent, so a
/// finished background job does not interrupt.
pub(crate) fn notify(model: Stored<UiModel>, message: &str) {
    let enabled = model.with(|m| m.rt.library.lock_or_recover().ui_flags.system_notifications);
    if !enabled {
        return;
    }
    let id = NEXT_NOTIFICATION.fetch_add(1, Ordering::Relaxed);
    drop(show_notification(
        Notification::new(format!("riff-{id}"), crate::APP_NAME, message.to_owned()).silent(true),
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
}
