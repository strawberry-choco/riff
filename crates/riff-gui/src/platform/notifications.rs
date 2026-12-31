//! OS notifications for background work, through nsh's notification service.
//!
//! This adapter is the sink: it installs itself on the bridge's notification
//! seam ([`riff_gui_bridge::notifications::install`]) and translates each
//! [`NotificationIntent`] the pump emits into one OS notification. The
//! classification and the manual-only policy live in the bridge; this file
//! keeps only the OS call and the persisted "System notifications" flag read.
//! A silent notification is used so a finished background job does not
//! interrupt.
//!
//! `show_notification` is a no-op where the platform cannot show one, so no
//! OS check is needed.

use std::rc::Rc;

use nsh_core::notifications::Notification;
use nsh_core::prelude::*;
use riff_backend::app::MutexExt;

use riff_gui_bridge::UiModel;
use riff_gui_bridge::notifications::NotificationIntent;

/// Install this adapter as the bridge's notification sink. Idempotent by
/// construction: the last install wins.
pub fn install() {
    riff_gui_bridge::notifications::install(Rc::new(show));
}

/// Show one intent as an OS notification when the persisted flag is on. A
/// silent notification is used so a finished background job does not
/// interrupt.
fn show(model: Stored<UiModel>, intent: &NotificationIntent) {
    let enabled = model.with(|m| m.rt.library.lock_or_recover().ui_flags.system_notifications);
    if !enabled {
        return;
    }
    drop(show_notification(
        Notification::new(intent.id.clone(), &intent.title, &intent.body).silent(intent.silent),
    ));
}
