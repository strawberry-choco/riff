//! The Duplicate Tracks view's signal-level operations: the projection
//! refresh, the visible-order rebuild, the visible-group count, the stage
//! predicate, the selected group and the copy-selection clear.
//!
//! They live in the bridge because they are functions over the signal bundle
//! the pump owns: the shell reaches for the visible-group count and the
//! selection clear on tab activation, the arrow step and Escape, and the
//! Duplicate Tracks screen reaches for the same ones. A refresh reads the
//! session's projection through the model and publishes it to the signals;
//! nothing here names a View surface.

use std::cmp::Ordering;
use std::path::PathBuf;
use std::sync::Arc;

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::ViewMode;
use riff_backend::app::views::{DuplicateGroupView, DuplicateScope, DuplicateScopedView};
use riff_gui_model::{DuplicateSort, DuplicateView, LeftTab};

use crate::UiModel;
use crate::state::UiState;

/// Whether the duplicate stage currently owns the stage: the Duplicates tab
/// is active, the Library view is not overridden by Now Playing or Settings,
/// and the Smart Playlist editor is not on top.
#[must_use]
pub fn stage_active(state: &UiState) -> bool {
    state.left_tab.get_untracked() == LeftTab::Duplicates
        && state.nav.get_untracked().view_mode == ViewMode::Library
        && !state.smart_editing.get_untracked()
}

/// Read the selected scope's projection through `SessionViews`, publish it
/// to the view signal, recompute the visible order and clamp the remembered
/// group selection. Shared by opening the tab, a scope change, resolution
/// writes and the returns from an override so every path refreshes through
/// the same read.
///
/// Re-exported at the crate root: the headless suites drive the refresh
/// directly, and the bridge edge is the one place they reach for it.
pub fn refresh_projection(model: Stored<UiModel>, state: UiState) {
    let scope = state
        .duplicate_scope
        .get_untracked()
        .map_or(DuplicateScope::All, DuplicateScope::Root);
    let roots: Vec<PathBuf> = model.with(|m| {
        let library = m.rt.library.lock_or_recover();
        library
            .library_paths
            .records()
            .iter()
            .filter(|record| !record.forgotten)
            .map(|record| record.last_mount_path.clone())
            .collect()
    });
    let scoped: Arc<DuplicateScopedView> =
        model.with(|m| m.rt.session_views.duplicate_view(&scope));
    let counts: Arc<[(PathBuf, usize)]> = model
        .with(|m| m.rt.session_views.duplicate_scope_counts(&roots))
        .into();
    state.duplicates.set(DuplicateView {
        groups: Arc::clone(&scoped.groups),
        coverage: scoped.coverage,
        failures: Arc::clone(&scoped.failures),
    });
    state.duplicate_scope_counts.set(counts);
    refresh_order(state);
}

/// Recompute the visible group indices from the projection, the search
/// needle, the sort mode and the show-ignored switch, then clamp the
/// selected group to a visible one. This is the one place the pane's list
/// order and the stage's selected group agree.
pub fn refresh_order(state: UiState) {
    let view = state.duplicates.get_untracked();
    let query = state.duplicate_search.get_untracked().trim().to_lowercase();
    let sort = state.duplicate_sort.get_untracked();
    let show_ignored = state.duplicate_show_ignored.get_untracked();
    let mut order: Vec<usize> = view
        .groups
        .iter()
        .enumerate()
        .filter(|(_, group)| show_ignored || !group.ignored)
        .filter(|(_, group)| query.is_empty() || group.search_text.contains(&query))
        .map(|(index, _)| index)
        .collect();
    match sort {
        DuplicateSort::Path => {}
        DuplicateSort::Tracks => order.sort_by(|left, right| {
            let left = &view.groups[*left];
            let right = &view.groups[*right];
            right
                .track_count()
                .cmp(&left.track_count())
                .then_with(|| left.key.cmp(&right.key))
        }),
        DuplicateSort::Wasted => order.sort_by(|left, right| {
            let left = &view.groups[*left];
            let right = &view.groups[*right];
            right
                .wasted_bytes()
                .cmp(&left.wasted_bytes())
                .then_with(|| left.key.cmp(&right.key))
        }),
        DuplicateSort::Confidence => order.sort_by(|left, right| {
            let left = &view.groups[*left];
            let right = &view.groups[*right];
            left.confidence
                .partial_cmp(&right.confidence)
                .unwrap_or(Ordering::Equal)
                .then_with(|| left.key.cmp(&right.key))
        }),
    }
    let order: Arc<[usize]> = order.into();
    let selected = state.duplicate_selected.get_untracked();
    let still_visible = selected
        .as_ref()
        .is_some_and(|key| order.iter().any(|&index| &view.groups[index].key == key));
    if !still_visible {
        // A Trash move that leaves a group with two or more copies changes
        // the group's key (the key is the member set), but a partial
        // failure's untrashed copies must stay selected in it. Follow the
        // selection to the surviving group before falling back to the next
        // visible group.
        let checked = state.duplicate_checked.get_untracked();
        let surviving = (!checked.is_empty())
            .then(|| {
                order.iter().copied().find(|&index| {
                    let group = &view.groups[index];
                    checked
                        .iter()
                        .all(|id| group.copies.iter().any(|copy| &copy.track.id == id))
                })
            })
            .flatten();
        if let Some(index) = surviving {
            state
                .duplicate_selected
                .set(Some(view.groups[index].key.clone()));
        } else {
            let next = order.first().map(|&index| view.groups[index].key.clone());
            state.duplicate_selected.set(next);
            clear_selection(state);
        }
    }
    state.duplicate_order.set(order);
}

/// The selected group, or the first visible group when the remembered key
/// has left the projection.
#[must_use]
pub fn selected_group(state: &UiState) -> Option<DuplicateGroupView> {
    let view = state.duplicates.get();
    let selected = state.duplicate_selected.get();
    selected
        .as_ref()
        .and_then(|key| view.groups.iter().find(|group| &group.key == key))
        .or_else(|| {
            state
                .duplicate_order
                .get()
                .first()
                .and_then(|&index| view.groups.get(index))
        })
        .cloned()
}

/// The visible group count: the pane's row count and the traversal's shape
/// read the same order, so a filtered or ignored group cannot be focused.
#[must_use]
pub fn visible_group_count(state: &UiState) -> usize {
    state.duplicate_order.get().len()
}

/// Clear the copy selection and the range anchor, and disarm an armed Trash
/// confirmation with them. Used by a group or scope switch, a sort or search
/// that can invalidate the visible copies, an ignore, and leaving the stage.
pub fn clear_selection(state: UiState) {
    state.duplicate_checked.set(Arc::from([]));
    state.duplicate_anchor.set(None);
    state.duplicate_confirm.set(None);
}
