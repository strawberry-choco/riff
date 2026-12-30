//! The Duplicates tool tab: the pane's scope, search, sort, pass control,
//! coverage and group rows, and the stage's group decision, copy rows,
//! failed-read review and empty states.
//!
//! The active Duplicates left tab is the source of truth for the split view
//! and the projection: selecting the tab lands here, the pump reads the
//! projection while the tab is active or Settings → Library is showing, and
//! Escape returns to the previously active navigation tab without changing
//! the pane's folded state.

mod pane;
mod pass;
mod resolve;
pub(crate) mod selection;
mod stage;

use std::cmp::Ordering;
use std::path::PathBuf;
use std::sync::Arc;

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::state::ViewMode;
use riff_backend::app::views::{DuplicateScope, DuplicateScopedView};
use riff_backend::domain::messages::LibraryKey;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::model::{DuplicateSort, DuplicateView, LeftTab};
use crate::shell::Focus;

pub use pass::coverage_line;
pub(crate) use pass::pass_control;

/// Whether the duplicate stage currently owns the stage: the Duplicates tab
/// is active, the Library view is not overridden by Now Playing or Settings,
/// and the Smart Playlist editor is not on top.
pub(crate) fn stage_active(state: &UiState) -> bool {
    state.left_tab.get_untracked() == LeftTab::Duplicates
        && state.nav.get_untracked().view_mode == ViewMode::Library
        && !state.smart_editing.get_untracked()
}

/// Escape's stage-overlay layer: leave the Duplicates view for the
/// previously active navigation tab (Library when none) without touching
/// the pane's folded state.
pub(crate) fn dismiss_escape(model: Stored<UiModel>, state: UiState) -> bool {
    if !stage_active(&state) {
        return false;
    }
    selection::clear(state);
    crate::shell::tool_tabs::leave_duplicates(model, state);
    true
}

/// Read the selected scope's projection through `SessionViews`, publish it
/// to the view signal, recompute the visible order and clamp the remembered
/// group selection. Shared by opening the tab, a scope change, resolution
/// writes and the returns from an override so every path refreshes through
/// the same read.
pub(crate) fn refresh_projection(model: Stored<UiModel>, state: UiState) {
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
pub(crate) fn refresh_order(state: UiState) {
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
            selection::clear(state);
        }
    }
    state.duplicate_order.set(order);
}

/// The selected group, or the first visible group when the remembered key
/// has left the projection.
#[must_use]
pub(crate) fn selected_group(
    state: &UiState,
) -> Option<riff_backend::app::views::DuplicateGroupView> {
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

/// The Duplicates left pane: the scope and pass controls when Library Paths
/// exist, the search and sort controls, the coverage and status lines, and
/// the Duplicate Group rows in a virtualized list.
pub(crate) fn pane(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    pane::pane(model, state, focus)
}

/// The stage: the selected group's title, evidence, decision facts, action
/// bands and copy rows, the failed-read review, or the shared empty state
/// for the scope.
pub fn screen(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    stage::screen(model, state, focus)
}

/// The row verb dispatch for the Duplicate Tracks stage: its single column
/// runs the standard track verbs on the selected group's copy. Group rows
/// are pane rows and go through `sidebar::activate`; Delete and Backspace
/// reach the copy selection's Trash confirmation instead of the no-op track
/// verb.
pub(crate) fn row_verb(
    model: Stored<UiModel>,
    state: UiState,
    row: usize,
    verb: crate::shell::actions::RowVerb,
) {
    let Some(group) = selected_group(&state) else {
        return;
    };
    if verb == crate::shell::actions::RowVerb::Remove {
        resolve::trash_row(model, state, &group, row);
        return;
    }
    let Some(copy) = group.copies.get(row) else {
        return;
    };
    crate::shell::actions::track_verb(model, &copy.track, verb);
}

/// The keyboard pane cursor's row count for the Duplicates tab: the visible
/// group list, not the unfiltered projection.
pub(crate) fn visible_group_count(state: &UiState) -> usize {
    state.duplicate_order.get().len()
}

/// The group row's label, shared by the row and its menu affordance.
#[must_use]
pub(crate) fn group_label(group: &riff_backend::app::views::DuplicateGroupView) -> String {
    crate::i18n::tr_args(
        LibraryKey::DuplicateGroupLabel,
        &[
            ("title", group.title.clone()),
            ("artist", group.artist.clone()),
            (
                "tracks",
                crate::i18n::tr_plural(
                    LibraryKey::DuplicateTrackCount,
                    group.track_count() as u64,
                    &[],
                ),
            ),
        ],
    )
}
