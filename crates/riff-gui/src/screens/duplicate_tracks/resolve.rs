//! The Duplicates tab's resolution verbs: mark a verified group "not a
//! duplicate" (and undo it), and move the selected copies to the platform
//! Trash. Every write is explicit: the ignore pair set is committed through
//! the Library mutation port, and file removal goes through the platform's
//! Trash service.

use nsh_core::prelude::*;
use riff_backend::app::events::NoticeSeverity;
use riff_backend::app::views::DuplicateGroupView;
use riff_backend::domain::TrackId;
use riff_backend::domain::messages::MenusKey;
use std::path::PathBuf;
use std::sync::Arc;

use crate::screens::duplicate_tracks::{refresh_projection, selection};
use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;
use riff_gui_model::i18n::{tr, tr_args};

/// The sorted pair set one group's "not a duplicate" decision records. The
/// store's CHECK requires the first path to sort before the second.
#[must_use]
pub fn group_pairs(group: &DuplicateGroupView) -> Arc<[(TrackId, TrackId)]> {
    let mut pairs =
        Vec::with_capacity(group.copies.len() * group.copies.len().saturating_sub(1) / 2);
    for (offset, left) in group.copies.iter().enumerate() {
        for right in &group.copies[offset + 1..] {
            let (a, b) = if left.track.id.0 <= right.track.id.0 {
                (left.track.id.clone(), right.track.id.clone())
            } else {
                (right.track.id.clone(), left.track.id.clone())
            };
            pairs.push((a, b));
        }
    }
    pairs.into()
}

/// Record the selected group as "not a duplicate". The group leaves the
/// visible list unless Show ignored is on; the returned pair set rides the
/// undo band until the listener restores it or ignores another group.
pub(crate) fn ignore_group(model: Stored<UiModel>, state: UiState, group: &DuplicateGroupView) {
    let pairs = group_pairs(group);
    selection::clear(state);
    match model.with(|m| m.rt.library_mutations.ignore_duplicate_pairs(&pairs)) {
        Ok(_) => {
            state.duplicate_ignore_undo.set(Some(pairs));
            refresh_projection(model, state);
        }
        Err(error) => riff_gui_bridge::toasts::push(
            state,
            NoticeSeverity::Error,
            tr(MenusKey::ToastDuplicateIgnoreFailedTitle),
            tr_args(
                MenusKey::ToastDuplicateIgnoreFailedBody,
                &[("detail", error.to_string())],
            ),
        ),
    }
}

/// Restore one ignored group by deleting its ignore pairs.
pub(crate) fn restore_group(model: Stored<UiModel>, state: UiState, group: &DuplicateGroupView) {
    selection::clear(state);
    restore_pairs(model, state, &group_pairs(group));
}

/// Undo the last ignore from the status band.
pub(crate) fn undo_ignore(model: Stored<UiModel>, state: UiState) {
    let Some(pairs) = state.duplicate_ignore_undo.get() else {
        return;
    };
    selection::clear(state);
    restore_pairs(model, state, &pairs);
    state.duplicate_ignore_undo.set(None);
}

fn restore_pairs(model: Stored<UiModel>, state: UiState, pairs: &[(TrackId, TrackId)]) {
    match model.with(|m| m.rt.library_mutations.restore_duplicate_pairs(pairs)) {
        Ok(_) => refresh_projection(model, state),
        Err(error) => riff_gui_bridge::toasts::push(
            state,
            NoticeSeverity::Error,
            tr(MenusKey::ToastDuplicateIgnoreFailedTitle),
            tr_args(
                MenusKey::ToastDuplicateIgnoreFailedBody,
                &[("detail", error.to_string())],
            ),
        ),
    }
}

/// The selection band's move-to-Trash action: arm the confirmation for the
/// selected copies, or confirm when the same ids are already armed.
pub(crate) fn trash_selection(model: Stored<UiModel>, state: UiState, group: &DuplicateGroupView) {
    request_trash(
        model,
        state,
        group,
        state.duplicate_checked.get_untracked().to_vec(),
    );
}

/// Delete's row verb: arm the confirmation for the selection, or for the
/// focused copy when the selection is empty. A second request naming the
/// same ids confirms.
pub(crate) fn trash_row(
    model: Stored<UiModel>,
    state: UiState,
    group: &DuplicateGroupView,
    row: usize,
) {
    let checked = state.duplicate_checked.get_untracked();
    let ids: Vec<TrackId> = if checked.is_empty() {
        group
            .copies
            .get(row)
            .map(|copy| vec![copy.track.id.clone()])
            .unwrap_or_default()
    } else {
        checked.to_vec()
    };
    request_trash(model, state, group, ids);
}

/// Confirm the armed snapshot, or re-arm when the request names other ids.
fn request_trash(
    model: Stored<UiModel>,
    state: UiState,
    group: &DuplicateGroupView,
    ids: Vec<TrackId>,
) {
    if ids.is_empty() {
        return;
    }
    if state.duplicate_confirm.get_untracked().as_deref() == Some(ids.as_slice()) {
        confirm_trash(model, state, group);
        return;
    }
    state.duplicate_confirm.set(Some(ids.into()));
}

/// Confirm the armed ids: map them to the current group's copies, clear the
/// selection at once, and hand the items to the Trash-then-remove path.
pub(crate) fn confirm_trash(model: Stored<UiModel>, state: UiState, group: &DuplicateGroupView) {
    let Some(armed) = state.duplicate_confirm.get_untracked() else {
        return;
    };
    let items: Vec<(TrackId, PathBuf)> = group
        .copies
        .iter()
        .filter(|copy| armed.iter().any(|id| id == &copy.track.id))
        .map(|copy| (copy.track.id.clone(), copy.track.file_path.clone()))
        .collect();
    selection::clear(state);
    riff_gui_bridge::intent::apply(
        model,
        state,
        &riff_gui_model::intent::TrackMenuIntent::TrashTracks(items),
    );
}
