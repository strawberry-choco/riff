//! The traversal's shape, built from the signal bundle: the per-surface row
//! counts the shell's `Shape` walks, and the folder tree's rows and reveal
//! offsets.
//!
//! The shell owns the traversal algorithm and the `Shape` type; this module
//! owns which surface publishes which rows. The bridge carries the counts the
//! pump and the bridge itself publish (`stage_row_count`, the Duplicates
//! group, the pane's rows), so nothing here names a View surface.

use riff_backend::app::state::{BrowseMode, ViewMode};
use riff_gui_bridge::duplicates;
use riff_gui_bridge::state::{FolderTarget, UiState};
use riff_gui_model::{LeftTab, NavView, OpenedList, RightTab, stage_plan_parts};
use riff_gui_theme::tokens;

use riff_gui_shell::sidebar;
use riff_gui_shell::tree::{FolderOpen, FolderRow, FolderTree};
use riff_gui_shell::{Shape, chrome_slots};

/// The shape of what is on screen now: the chrome's availability, the
/// sidebar's row count, and the stage's row count per column.
///
/// The Library stage's row counts. The opened lists publish their single
/// column: a playlist's entry count, a smart list's track count, a custom
/// list's total. A Library browse stage publishes its plan's full vector, one
/// entry per [`stage_plan_parts`] column in plan order: the entity columns'
/// counts from the pump's `columns` batches and the Tracks column's from the
/// listing total. A stage whose read has not landed yet counts as zero rows,
/// so the cursor cannot land where the loading block stands. A flat stage is
/// the plan's single column. The folders stage publishes its flattened
/// target cache: one single-listing column whose count the tree and the
/// cursor share. Every other surface reports no stage rows.
#[must_use]
pub(crate) fn shape(state: &UiState) -> Shape {
    let nav = state.nav.get();
    let flags = state.settings.get().flags;
    let tab = state.left_tab.get();
    let toast = !state.toasts.get().is_empty();
    // The active tab owns the stage family: Settings, Now Playing and the
    // smart-list editor take the stage without rows, so a list left open
    // behind them must not publish rows the cursor can land on. The
    // Duplicates tab publishes its selected group's single Tracks column.
    let stage_rows = if nav.view_mode != ViewMode::Library || state.smart_editing.get() {
        Vec::new()
    } else {
        match tab {
            LeftTab::Library => match nav.browse_mode {
                BrowseMode::Folders => vec![state.folder_targets.get().len()],
                BrowseMode::Library => {
                    let plan =
                        stage_plan_parts(nav.browse_mode, nav.library_section, &nav.browser_path);
                    plan.iter()
                        .map(|kind| state.stage_row_count(kind))
                        .collect()
                }
            },
            LeftTab::SmartLists => match nav.open.as_ref() {
                Some(OpenedList::SmartList(_)) => vec![
                    state
                        .smart_list_detail
                        .get()
                        .map_or(0, |detail| detail.tracks.len()),
                ],
                Some(OpenedList::CustomList(_)) => vec![state.custom_list_total.get()],
                _ => Vec::new(),
            },
            LeftTab::Playlists => match nav.open.as_ref() {
                Some(OpenedList::Playlist(_)) => {
                    vec![
                        state
                            .playlist_detail
                            .get()
                            .map_or(0, |detail| detail.rows.len()),
                    ]
                }
                _ => Vec::new(),
            },
            LeftTab::Duplicates => {
                if state.duplicate_failures_open.get() {
                    vec![state.duplicates.get().failures.len()]
                } else {
                    duplicates::selected_group(state)
                        .map_or_else(Vec::new, |group| vec![group.copies.len()])
                }
            }
            LeftTab::Flagged => vec![state.flagged.get().coverage.flagged],
            LeftTab::Settings => Vec::new(),
        }
    };
    Shape {
        chrome: chrome_slots(
            flags.advanced_mode,
            nav.view_mode == ViewMode::NowPlaying,
            toast,
        ),
        rail_tabs: state.left_tool_order.get().len(),
        sidebar_rows: sidebar_rows(state),
        right_rail_tabs: RightTab::ALL.len(),
        stage: stage_rows,
        queue_rows: queue_rows(state, &nav),
    }
}

/// The sidebar's row count: zero while the pane is folded, the Duplicates
/// pane's visible groups, or the active tab's pane rows.
fn sidebar_rows(state: &UiState) -> usize {
    if !state.left_pane_open.get() {
        return 0;
    }
    if state.left_tab.get() == LeftTab::Duplicates {
        return duplicates::visible_group_count(state);
    }
    sidebar::active_pane_rows(state).len()
}

/// The queue segment's live row count: the floating panel on every screen
/// but Now Playing, and that screen's inline block always. The pinned
/// current row exists only while something plays, so with no current track
/// the segment starts at the first upcoming row.
fn queue_rows(state: &UiState, nav: &NavView) -> usize {
    if nav.view_mode == ViewMode::NowPlaying || state.queue_open.get() {
        let playback = state.playback.get();
        usize::from(playback.current.is_some()) + playback.up_next.len()
    } else {
        0
    }
}

/// The folder tree's rows and the content offset each is revealed at, or
/// `None` when the Folders stage does not own the stage. The offsets are the
/// accumulated row heights — a folder row is the cover plus its vertical
/// padding, a track row is [`tokens::ROW_H`], and the tree's gap sits between
/// rows.
#[must_use]
pub(crate) fn folder_tree(state: &UiState) -> Option<FolderTree> {
    if riff_gui_model::stage_of(&state.nav.get_untracked())
        != Some(riff_gui_model::StageKind::Folders)
    {
        return None;
    }
    let targets = state.folder_targets.get_untracked();
    let mut rows = Vec::with_capacity(targets.len());
    let mut offsets = Vec::with_capacity(targets.len());
    let mut offset = 0.0_f32;
    for target in &targets {
        rows.push(FolderRow {
            depth: target.depth(),
            folder: match target {
                FolderTarget::Folder { path, expanded, .. } => Some(FolderOpen {
                    path: path.clone(),
                    expanded: *expanded,
                }),
                FolderTarget::Track { .. } => None,
            },
        });
        offsets.push(offset);
        offset += row_height(target) + tokens::SPACE_XS;
    }
    Some(FolderTree {
        rows,
        offsets,
        content_height: offset,
    })
}

/// One tree row's height: a folder row is the cover plus its vertical
/// padding, a direct track row is the row height.
fn row_height(target: &FolderTarget) -> f32 {
    match target {
        FolderTarget::Folder { .. } => tokens::ROW_COVER + 2.0 * tokens::SPACE_XS,
        FolderTarget::Track { .. } => tokens::ROW_H,
    }
}
