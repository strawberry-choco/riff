//! The Duplicates stage's copy selection: one set of Track ids scoped to the
//! selected Duplicate Group, with the last plain or Ctrl/Cmd-clicked copy as
//! the Shift range's anchor. Every write disarms an armed Trash confirmation,
//! because a confirmation holds the ids it names.

use riff_backend::app::views::DuplicateCopyView;
use riff_backend::domain::TrackId;
use std::sync::Arc;

use riff_gui_bridge::state::UiState;

/// Replace the selection with exactly one copy and make it the range anchor.
pub(crate) fn select_plain(state: UiState, id: &TrackId) {
    state.duplicate_checked.set(Arc::from([id.clone()]));
    state.duplicate_anchor.set(Some(id.clone()));
    disarm(state);
}

/// Toggle one copy in the selection and make it the range anchor. The
/// checkbox and Ctrl/Cmd-click share this rule.
pub(crate) fn toggle_selection(state: UiState, id: &TrackId) {
    let current = state.duplicate_checked.get_untracked();
    let next: Arc<[TrackId]> = if current.iter().any(|checked| checked == id) {
        current
            .iter()
            .filter(|checked| *checked != id)
            .cloned()
            .collect::<Vec<TrackId>>()
            .into()
    } else {
        let mut next = current.to_vec();
        next.push(id.clone());
        next.into()
    };
    state.duplicate_checked.set(next);
    state.duplicate_anchor.set(Some(id.clone()));
    disarm(state);
}

/// Replace the selection with the inclusive range from the anchor to the
/// clicked copy, over the group's copy order. A missing anchor falls back to
/// a plain selection; the anchor never moves on a range gesture.
pub(crate) fn select_range(state: UiState, copies: &[DuplicateCopyView], id: &TrackId) {
    let Some(clicked) = copies.iter().position(|copy| &copy.track.id == id) else {
        return;
    };
    let Some(anchor) = state.duplicate_anchor.get_untracked() else {
        select_plain(state, id);
        return;
    };
    let Some(anchor_index) = copies.iter().position(|copy| copy.track.id == anchor) else {
        select_plain(state, id);
        return;
    };
    let (start, end) = if anchor_index <= clicked {
        (anchor_index, clicked)
    } else {
        (clicked, anchor_index)
    };
    let next: Arc<[TrackId]> = copies[start..=end]
        .iter()
        .map(|copy| copy.track.id.clone())
        .collect::<Vec<TrackId>>()
        .into();
    state.duplicate_checked.set(next);
    disarm(state);
}

/// Clear the selection and the range anchor. Used by a group or scope switch,
/// a sort or search that can invalidate the visible copies, an ignore, and
/// leaving the stage.
pub(crate) fn clear(state: UiState) {
    state.duplicate_checked.set(Arc::from([]));
    state.duplicate_anchor.set(None);
    disarm(state);
}

/// Drop any armed confirmation without touching the selection.
pub(crate) fn disarm(state: UiState) {
    state.duplicate_confirm.set(None);
}
