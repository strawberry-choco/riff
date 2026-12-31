//! The Smart Playlist editor's signal-level operations: whether a draft is
//! unsaved, abandoning the editor, starting a new draft and the rename band's
//! opening write.
//!
//! They live in the bridge because they are functions over the signal bundle
//! the pump owns: the shell reaches for the close and the unsaved-draft
//! predicate on every tab switch, view switch and view-mode change, and the
//! Smart Playlist editor reaches for the same ones. The editor's own element
//! stays in the View surface.

use std::sync::Arc;

use riff_backend::domain::PlaylistId;
use riff_gui_model::rules::SmartDraft;

use crate::state::UiState;

/// Whether an unsaved smart-rule draft blocks a tab or view switch. The
/// existing discard band owns the question; the switch stands still until it
/// answers.
#[must_use]
pub fn has_unsaved_draft(state: UiState) -> bool {
    if !state.smart_editing.get_untracked() {
        return false;
    }
    let dirty = state
        .smart_draft
        .get_untracked()
        .zip(state.smart_saved.get_untracked())
        .is_some_and(|(draft, saved)| draft.differs_from(&saved));
    dirty || state.smart_saved.get_untracked().is_none()
}

/// Abandon the editor: the flag, the draft and every line it carried go
/// together.
pub fn close(state: UiState) {
    state.smart_editing.set(false);
    state.smart_confirm_discard.set(false);
    state.smart_status.set(None);
    state.smart_name_reason.set(None);
    state.smart_row_reasons.set(Vec::new());
    state.smart_draft.set(None);
    state.smart_name.set(String::new());
    clear_picker(state);
}

/// Start a new draft: the editor takes the stage with an empty rule tree.
pub fn create_new(state: UiState) {
    let draft = SmartDraft::new();
    state.smart_draft.set(Some(draft.clone()));
    state.smart_saved.set(Some(draft));
    state.smart_name.set(String::new());
    state.smart_name_reason.set(None);
    state.smart_row_reasons.set(Vec::new());
    state.smart_status.set(None);
    state.smart_confirm_discard.set(false);
    clear_picker(state);
    state.smart_editing.set(true);
    state.smart_draft_rev.update(|rev| *rev += 1);
}

/// Open the rename band on a saved custom list, seeded with its current name.
pub fn begin_rename(state: UiState, id: &PlaylistId) {
    let name = state
        .custom_lists
        .get()
        .iter()
        .find(|row| &row.id == id)
        .map_or_else(|| id.0.clone(), |row| row.name.clone());
    state.smart_rename_draft.set(name);
    state.smart_rename_error.set(None);
    state.smart_delete_confirm.set(false);
    state.smart_renaming.set(true);
}

/// Drop the value picker's scratch rows: they belong to the open draft.
fn clear_picker(state: UiState) {
    state.smart_picker_field.set(None);
    state.smart_picker_texts.set(Arc::from([]));
    state.smart_picker_numbers.set(Arc::from([]));
}
