//! The Settings → About manual update-check trigger.
//!
//! Signals are `!Send` (P0 correction 9), so this function runs on the engine
//! thread: it marks [`UpdateCheckState::Checking`] before submitting one
//! request to the Composition Root's dedicated worker, and ignores a second
//! press while a check is in flight. The worker writes no signals; the pump
//! lands the settled outcome on the next tick, strictly outside the
//! `stored` borrow (P0 correction 20).

use nsh_core::prelude::Stored;
use riff_gui_model::UpdateCheckState;

use crate::UiModel;
use crate::state::UiState;

/// Request one manual update check from the About page.
///
/// The signal write and the `model.with(...)` borrow never overlap: `Checking`
/// is set first, then the front-end handle submits to the worker channel.
pub fn request(model: Stored<UiModel>, state: UiState) {
    if state.update_check.get_untracked() == UpdateCheckState::Checking {
        return;
    }
    state.update_check.set(UpdateCheckState::Checking);
    model.with(|m| m.rt.update_checks.request());
}
