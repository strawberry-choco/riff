//! The Settings page's signal-level operations: the page-local transient
//! clear on entry and leave, and the page's glyph.
//!
//! They live in the bridge because they are functions over the signal bundle
//! the pump owns: the shell reaches for the clear on every tab switch into or
//! out of Settings, and the Settings pane and screen reach for the same ones.
//! The pages' own elements stay in the View surface.

use riff_gui_model::SettingsPage;
use riff_gui_theme::icons::Icon;

use crate::state::UiState;

/// The Settings page's glyph: one icon per page, shared by the pane's rows and
/// the screen's header so the two cannot drift.
#[must_use]
pub fn page_icon(page: SettingsPage) -> Icon {
    match page {
        SettingsPage::Library => Icon::Library,
        SettingsPage::Playback => Icon::VolumeHigh,
        SettingsPage::Appearance => Icon::Sun,
        SettingsPage::Advanced => Icon::Settings,
        SettingsPage::About => Icon::Disc,
        SettingsPage::Language => Icon::Globe,
    }
}

/// Clear the page-local transient state when Settings is entered or left: an
/// armed Clear library band and a stale status line belong to one visit and
/// never survive a tab switch. Shared by the rail, the Escape return and the
/// explicit Settings openers.
pub fn entered(state: UiState) {
    state.clear_confirm.set(false);
    state.settings_status.set(None);
    state.library_locate_row.set(None);
    state
        .library_locate_candidates
        .set(std::sync::Arc::from([]));
    state.library_relocation.set(None);
    state.library_diagnostics.set(None);
}
