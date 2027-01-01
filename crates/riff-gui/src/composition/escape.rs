//! The one Escape dispatcher: one documented order, first match wins, every
//! layer idempotent and read untracked. Ticket 03 owns the order and the
//! search, band and cursor layers; tickets 07/08/09/10 fill their own layer
//! functions below — they never reorder the list or bind a second Escape.
//!
//! Ticket 09 moved the chain into the app crate's composition: the layers
//! that name a View surface (the tag editor's cancel, Up Next, the search
//! flow, Now Playing, the Duplicates stage, Settings, the smart-list editor
//! and the right pane) live here, the framework layers around them (the rail
//! drag, the sheet, the armed confirmations and the traversal cursor) stay
//! the shell's. The order is the documented one and is not reordered.
//!
//! The shell binds this once at the root with `When::Always`, the only
//! reliable path while a native field owns the keyboard: `Input`'s own
//! `on_key_down` never sees Escape on a desktop backend (and headless never
//! delivers it), so a field-local copy is not the hook it looks like.

use nsh_core::prelude::*;

use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;

use riff_gui_shell::{ChromeSlot, Slot};

/// Escape, in order: a live left-rail drag; the framework menu (OS-owned,
/// nothing to call here); a shell sheet (the keyboard reference, then the
/// license sheet, then the enlarged spectrogram popup, then the enlarged
/// cover popup); an armed destructive confirmation; an inline edit band;
/// Up Next; the search field and its query; Now Playing, Settings or the
/// smart-list editor; then the traversal cursor. The last layer always
/// consumes the key, so Escape never falls through to a platform default.
pub(crate) fn handle(
    model: Stored<UiModel>,
    state: UiState,
    focus: Signal<Option<Slot>>,
    search: ElementRef,
) {
    // 0. A live rail drag: cancel it and restore the original order before
    //    any other layer sees the key.
    if riff_gui_shell::tool_tabs::cancel_drag(state) {
        return;
    }
    // 1. The framework's native menu is OS-owned: the platform dismisses it
    //    before the app sees the key. Headless closes it through the
    //    framework's own `close_menu`, so there is nothing to call here.
    // 2. The shell sheets: the keyboard reference, then the license sheet,
    //    then the enlarged spectrogram popup, then the enlarged cover popup.
    //    Only one ever shows, and each flag decides; first match wins.
    if dismiss_sheet(state) {
        return;
    }
    // 3. An armed destructive confirmation: close the band only, never the
    //    surface under it.
    if dismiss_confirmation(state) {
        return;
    }
    // 4. An inline edit band: cancel the edit, keep the surface (the tag
    //    editor closes, the inspector stays).
    if dismiss_inline_edit(model, state) {
        return;
    }
    // 5. Up Next (ticket 08 closes the panel and returns the cursor to the
    //    queue toggle, so the next Enter reopens it).
    if riff_gui_screens::queue::dismiss_escape(model, state) {
        focus.set(Some(Slot::Chrome(ChromeSlot::Queue)));
        return;
    }
    // 6. The search query, then the field's visible text (the epoch remount).
    if dismiss_search(model, state, search) {
        return;
    }
    // 7. Now Playing (07), Settings (09) and the smart-list editor (09).
    if dismiss_screen(model, state) {
        return;
    }
    // 8. The traversal cursor: the last thing Escape owns.
    focus.set(None);
}

/// Layer 2, the shell sheets: the keyboard reference first, then the
/// license sheet, then the enlarged spectrogram popup, then the enlarged
/// cover popup (the one-sheet rule means at most one is open, so first match
/// wins). Close it before any band or screen under it is touched;
/// `close_on_escape` reports the same dismissal through `on_cancel`, and
/// both paths are idempotent.
fn dismiss_sheet(state: UiState) -> bool {
    riff_gui_shell::sheet::dismiss(state)
        || riff_gui_shell::license_sheet::dismiss(state)
        || riff_gui_screens::fidelity::dismiss_spectrogram(state)
        || riff_gui_screens::inspector::dismiss_cover_popup(state)
}

/// Layer 3, an armed destructive confirmation: the playlist delete band,
/// the settings clear-library band, the Up Next clear band, the Duplicates
/// trash band, the smart editor's discard band, the tag editor's discard
/// band, and the saved smart list's delete band. Only the band closes; the
/// surface that asked stays.
fn dismiss_confirmation(state: UiState) -> bool {
    if state.duplicate_confirm.get_untracked().is_some() {
        state.duplicate_confirm.set(None);
        return true;
    }
    if state.playlist_delete_confirm.get_untracked() {
        state.playlist_delete_confirm.set(false);
        return true;
    }
    if state.queue_clear_confirm.get_untracked() {
        state.queue_clear_confirm.set(false);
        return true;
    }
    if state.clear_confirm.get_untracked() {
        state.clear_confirm.set(false);
        return true;
    }
    if state.smart_confirm_discard.get_untracked() {
        state.smart_confirm_discard.set(false);
        return true;
    }
    if state.tag_confirm_discard.get_untracked() {
        state.tag_confirm_discard.set(false);
        state.tag_pending_target.set(None);
        return true;
    }
    if state.smart_delete_confirm.get_untracked() {
        state.smart_delete_confirm.set(false);
        return true;
    }
    false
}

/// Layer 4, an inline edit band: the playlist and custom-list rename bands
/// cancel; the tag editor cancels while the inspector stays open.
fn dismiss_inline_edit(model: Stored<UiModel>, state: UiState) -> bool {
    if state.playlist_renaming.get_untracked() {
        state.playlist_renaming.set(false);
        return true;
    }
    if state.smart_renaming.get_untracked() {
        state.smart_renaming.set(false);
        return true;
    }
    if state.tag_edit.get_untracked().is_some() {
        riff_gui_screens::inspector::tag_editor::cancel(model);
        return true;
    }
    false
}

/// Layer 6, the search: a non-empty query clears through the search flow
/// (the full listing restores, the field blurs) and the visible text is
/// emptied by the epoch remount. An empty query is not consumed here.
fn dismiss_search(model: Stored<UiModel>, state: UiState, search: ElementRef) -> bool {
    if state.search.get_untracked().is_empty() {
        return false;
    }
    riff_gui_screens::library::search::escape(model, search);
    state.search_focused.set(false);
    state
        .search_epoch
        .update(|epoch| *epoch = epoch.wrapping_add(1));
    true
}

/// Layer 7, the stage overlays and the right pane: Now Playing (07),
/// Settings (09), the smart-list editor (09), and the active right-pane tab
/// when it shows a readout (Properties) or a report (Fidelity), never a
/// placeholder-only pane. Each surface keeps its own function.
pub(crate) fn dismiss_screen(model: Stored<UiModel>, state: UiState) -> bool {
    if riff_gui_screens::now_playing::dismiss_escape(model, state) {
        return true;
    }
    if riff_gui_screens::duplicate_tracks::dismiss_escape(model, state) {
        return true;
    }
    if riff_gui_screens::settings::dismiss_escape(model, state) {
        return true;
    }
    if riff_gui_screens::smart_playlists::editor::dismiss_escape(model, state) {
        return true;
    }
    riff_gui_screens::inspector::dismiss_escape(model, state)
}
