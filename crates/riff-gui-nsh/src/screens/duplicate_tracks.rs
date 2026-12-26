//! The Duplicates tool tab: the left pane holding the scope selector, the
//! manual Fingerprint Pass control, the coverage line and the Duplicate Group
//! rows, and the stage showing the selected group's title, evidence line and
//! standard virtualized Track rows.
//!
//! The active Duplicates left tab is the source of truth for the split view
//! and the projection: selecting the tab lands here, the pump reads the
//! projection while the tab is active or Settings → Library is showing, and
//! Escape returns to the previously active navigation tab without changing
//! the pane's folded state.

use nsh_base::{SelectItem, SelectValue, select};
use nsh_core::prelude::*;
use riff_backend::app::fingerprint_service::FingerprintCommand;
use riff_backend::app::state::ViewMode;
use riff_backend::app::views::{DuplicateCoverage, DuplicateGroupView, DuplicateScope};

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::components::button::{self, Density, Weight};
use crate::components::empty_state;
use crate::components::track_row::{self, RowMode, TrackRowView, text_tooltip};
use crate::components::{POPUP_CLASS, POPUP_LIST_CLASS};
use crate::model::{LeftTab, display_path};
use crate::shell::{Focus, Slot, reveal_focused_row};
use crate::theme::icons::Icon;
use crate::theme::motion::MotionWash;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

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
    crate::shell::tool_tabs::leave_duplicates(model, state);
    true
}

/// The pass control's label for the current coverage and running state.
/// Running is Cancel; otherwise an incomplete scope offers Analyze remaining,
/// and an unanalyzed library offers Find duplicates (as does a complete one,
/// to re-check changed files).
#[must_use]
pub fn pass_label(coverage: &DuplicateCoverage, running: bool) -> &'static str {
    if running {
        "Cancel"
    } else if coverage.is_untouched() {
        "Find duplicates"
    } else if !coverage.is_complete() {
        "Analyze remaining"
    } else {
        "Find duplicates"
    }
}

/// The coverage line: analyzed of total, pending and failed.
#[must_use]
pub fn coverage_line(coverage: &DuplicateCoverage) -> String {
    format!(
        "Analyzed {} of {} \u{b7} {} pending \u{b7} {} failed",
        coverage.analyzed,
        coverage.total,
        coverage.pending(),
        coverage.failed
    )
}

/// The group's muted evidence line: the lowest pairwise matcher confidence
/// and overlap across the clique.
#[must_use]
pub fn evidence_line(group: &DuplicateGroupView) -> String {
    format!(
        "Match confidence {:.0}% \u{b7} overlap {:.0}%",
        group.confidence * 100.0,
        group.overlap_ratio * 100.0
    )
}

/// The empty state's classification for the selected scope. The copy is the
/// spec's: no folders, no analysis, partial, complete, path scope.
enum EmptyKind {
    NoFolders,
    NoAnalysis,
    PathScope,
    Partial,
    Complete,
}

fn empty_kind(has_folders: bool, scoped: bool, coverage: &DuplicateCoverage) -> EmptyKind {
    if !has_folders {
        return EmptyKind::NoFolders;
    }
    if coverage.is_untouched() {
        return EmptyKind::NoAnalysis;
    }
    if scoped {
        return EmptyKind::PathScope;
    }
    if !coverage.is_complete() {
        return EmptyKind::Partial;
    }
    EmptyKind::Complete
}

/// The selected group's index, clamped to the current group list.
fn selected_index(groups: &[DuplicateGroupView], selected: usize) -> usize {
    if groups.is_empty() {
        0
    } else {
        selected.min(groups.len() - 1)
    }
}

/// Read the selected scope's projection through `SessionViews`, publish it to
/// the view signal and clamp the remembered group selection when the list
/// shrinks. Shared by opening the tab, a scope change and the returns from
/// an override so every path refreshes through the same read.
pub(crate) fn refresh_projection(model: Stored<UiModel>, state: UiState) {
    let scope = state
        .duplicate_scope
        .get_untracked()
        .map_or(DuplicateScope::All, DuplicateScope::Root);
    let view = model.with(|m| {
        let groups = m.rt.session_views.duplicate_groups(&scope);
        let coverage = m.rt.session_views.duplicate_coverage(&scope);
        crate::model::DuplicateView { groups, coverage }
    });
    let len = view.groups.len();
    let selected = state.duplicate_selected.get_untracked();
    let clamped = if len == 0 { 0 } else { selected.min(len - 1) };
    if clamped != selected {
        state.duplicate_selected.set(clamped);
    }
    state.duplicates.set(view);
}

/// The Duplicates left pane: the scope and pass controls when Library Paths
/// exist, the coverage line, and the Duplicate Group rows in the shared
/// pane-row cursor. The pane scrolls itself independently of the stage.
pub(crate) fn pane(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let palette = state.palette;
    crate::shell::sidebar::pane_shell(
        palette,
        "duplicates-pane",
        scroll()
            .flex_1()
            .flex_col()
            .gap(px(tokens::SPACE_LG))
            .test_id("left-pane-rows")
            .child(dynamic(move || pane_controls(model, state)))
            .child(dynamic(move || group_rows(model, state, focus))),
    )
}

/// The pane's controls: the full-width scope selector and primary pass
/// action when folders exist, then the muted coverage line. With no Library
/// Paths the scope and pass controls are omitted so no dead primary action
/// appears; the pane keeps its frame.
fn pane_controls(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let has_paths = !state.library_paths.get().is_empty();
    let mut column = view().w_full().flex_col().gap(px(tokens::SPACE_MD));
    if has_paths {
        column = column
            .child(dynamic(move || scope_selector(model, state).into_element()))
            .child(dynamic(move || {
                let coverage = state.duplicates.get().coverage;
                view()
                    .w_full()
                    .flex_col()
                    .child(
                        pass_control(
                            model,
                            state,
                            &coverage,
                            "duplicate-pass",
                            "duplicate-cancel",
                            "duplicate-progress",
                            Density::Compact,
                        )
                        .into_element(),
                    )
                    .into_element()
            }));
    }
    column
        .child(dynamic(move || {
            let coverage = state.duplicates.get().coverage;
            text(coverage_line(&coverage))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("duplicate-coverage")
                .into_element()
        }))
        .into_element()
}

/// The Duplicate Group rows: left-pane rows in the shared cursor slot. An
/// empty list renders no copy here — the stage owns every empty state.
fn group_rows(_model: Stored<UiModel>, state: UiState, focus: Focus) -> AnyElement {
    let len = state.duplicates.get().groups.len();
    view()
        .w_full()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .test_id("duplicate-groups")
        .role(AccessibilityRole::Tablist)
        .label("Duplicate groups")
        .children((0..len).map(|index| group_row(state, focus, index)))
        .into_element()
}

/// One Duplicate Group row: 44 px, title in 14 px Bone, artist and copy count
/// in 12 px Bone Dim / Smoke, with the raised selection band and the shared
/// hover and focus treatments. A press selects the group for the stage.
#[allow(clippy::too_many_lines)]
fn group_row(state: UiState, focus: Focus, index: usize) -> impl IntoElement {
    let palette = state.palette;
    let selected = move || {
        let view = state.duplicates.get();
        selected_index(&view.groups, state.duplicate_selected.get()) == index
            && !view.groups.is_empty()
    };
    let selected_a11y = selected;
    let hover_selected = selected;
    let label = move || {
        state.duplicates.get().groups.get(index).map_or_else(
            || "Duplicate group".to_owned(),
            |group| {
                format!(
                    "{}, {}, {}",
                    group.title,
                    group.artist,
                    copies_label(group.copy_count())
                )
            },
        )
    };
    let row = view()
        .w_full()
        .h(px(tokens::ROW_H))
        .flex_col()
        .justify_center()
        .gap(px(tokens::SPACE_XS))
        .px(px(tokens::SPACE_MD))
        .rounded(px(tokens::RADIUS_SM))
        .test_id("duplicate-group")
        .label(label)
        .role(AccessibilityRole::Tab)
        .accessibility_state(move || AccessibilityState {
            selected: selected_a11y(),
            ..AccessibilityState::default()
        })
        .bg(move || {
            if selected() {
                palette.get().surface_3
            } else {
                transparent_black()
            }
        })
        .hover_wash()
        .hover(|s| {
            let selected = hover_selected;
            s.bg(move || {
                if selected() {
                    palette.get().surface_3
                } else {
                    palette.get().row_hover
                }
            })
        })
        .on_press(move || {
            state.duplicate_selected.set(index);
            focus.set(Slot::Sidebar(index));
        })
        .child(
            text(move || {
                state
                    .duplicates
                    .get()
                    .groups
                    .get(index)
                    .map_or_else(String::new, |group| group.title.clone())
            })
            .role_body()
            .truncate()
            .text_color(move || palette.get().ink)
            .test_id("duplicate-group-title"),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .child(
                    text(move || {
                        state
                            .duplicates
                            .get()
                            .groups
                            .get(index)
                            .map_or_else(String::new, |group| group.artist.clone())
                    })
                    .flex_1()
                    .role_label()
                    .truncate()
                    .text_color(move || palette.get().ink_2)
                    .test_id("duplicate-group-artist"),
                )
                .child(
                    text(move || {
                        state
                            .duplicates
                            .get()
                            .groups
                            .get(index)
                            .map_or_else(String::new, |group| copies_label(group.copy_count()))
                    })
                    .role_label()
                    .text_color(move || palette.get().ink_3)
                    .test_id("duplicate-group-copies"),
                ),
        );
    crate::shell::ring_when(
        crate::shell::tab_ring(row, palette),
        move || focus.is(Slot::Sidebar(index)),
        palette,
    )
}

fn copies_label(count: usize) -> String {
    if count == 1 {
        "1 copy".to_owned()
    } else {
        format!("{count} copies")
    }
}

/// The scope selector: All folders plus one entry per registered Library
/// Path, labelled by its display path. It fills the pane's width.
fn scope_selector(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    let paths = state.library_paths.get();
    let current = state.duplicate_scope.get();
    let current_value = current
        .as_ref()
        .and_then(|selected| paths.iter().position(|row| &row.path == selected))
        .map_or_else(|| "all".to_owned(), |index| format!("root:{index}"));
    let label = current.as_ref().map_or_else(
        || "All folders".to_owned(),
        |selected| display_path(selected),
    );
    let mut items = vec![SelectItem::new("all", "All folders")];
    for (index, row) in paths.iter().enumerate() {
        items.push(SelectItem::new(
            format!("root:{index}"),
            display_path(&row.path),
        ));
    }
    select()
        .items(items)
        .value(SelectValue::Controlled(Some(SharedString::from(
            current_value,
        ))))
        .accessibility_label("Scope")
        .popup_class(POPUP_CLASS)
        .list_class(POPUP_LIST_CLASS)
        .trigger(chip(palette, label, "duplicate-scope"))
        .on_change(move |value: &Option<SharedString>| {
            let Some(value) = value.as_deref() else {
                return;
            };
            if value == "all" {
                state.duplicate_scope.set(None);
            } else if let Some(index) = value
                .strip_prefix("root:")
                .and_then(|rest| rest.parse::<usize>().ok())
            {
                let path = state
                    .library_paths
                    .get_untracked()
                    .get(index)
                    .map(|row| row.path.clone());
                let Some(path) = path else {
                    return;
                };
                state.duplicate_scope.set(Some(path));
            } else {
                return;
            }
            state.duplicate_selected.set(0);
            refresh_projection(model, state);
        })
}

/// The scope chip the select's trigger wears: current scope word and a
/// chevron, full width with the test id and accessible name on the trigger
/// itself.
fn chip(palette: Signal<crate::theme::Palette>, label: String, id: &'static str) -> View {
    view()
        .test_id(id)
        .label(label.clone())
        .w_full()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XS))
        .px(px(tokens::SPACE_SM))
        .py(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_SM))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().border)
        .focus_visible(move |s| s.border_color(move || palette.get().focus_ring))
        .bg(move || palette.get().surface_2)
        .hover_wash()
        .hover(|s| s.bg(move || palette.get().surface_3))
        .child(
            text(label)
                .flex_1()
                .truncate()
                .role_label()
                .text_color(move || palette.get().ink_2),
        )
        .child(
            text("\u{25be}")
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
}

/// The manual Fingerprint Pass control: Cancel with live progress while the
/// pass runs, otherwise the coverage-dependent Find duplicates / Analyze
/// remaining button. Shared by the Duplicates pane and the Settings card,
/// each with its own test ids.
pub(crate) fn pass_control(
    model: Stored<UiModel>,
    state: UiState,
    coverage: &DuplicateCoverage,
    pass_id: &'static str,
    cancel_id: &'static str,
    progress_id: &'static str,
    density: Density,
) -> impl IntoElement {
    let palette = state.palette;
    let running = state.fingerprint_running.get();
    if running {
        let (done, total) = state.fingerprint_progress.get();
        let progress = if total == 0 {
            String::new()
        } else {
            format!("{done}/{total}")
        };
        view()
            .w_full()
            .flex_row()
            .items_center()
            .gap(px(tokens::SPACE_MD))
            .child(
                button::text(
                    palette,
                    cancel_id,
                    "Cancel",
                    "Cancel",
                    Weight::Secondary,
                    density,
                    move || model.with(|m| m.rt.fingerprints.cancel()),
                )
                .into_element(),
            )
            .child(
                text(progress)
                    .role_label()
                    .text_color(move || palette.get().ink_2)
                    .test_id(progress_id),
            )
            .into_element()
    } else {
        let label = pass_label(coverage, false);
        button::text(
            palette,
            pass_id,
            label,
            label,
            Weight::Primary,
            density,
            move || {
                model.with(|m| {
                    m.rt.fingerprints.submit(FingerprintCommand::RunPass);
                });
            },
        )
        .into_element()
    }
}

/// The stage: the selected group's one-line title, evidence line and
/// virtualized Track rows, or the shared empty state for the scope. The
/// stage carries no page title, scope control, coverage line or Back button.
pub fn screen(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let palette = state.palette;
    let tracks_list = element_ref();
    reveal_focused_row(
        focus,
        tracks_list,
        || 0,
        move || {
            let view = state.duplicates.get();
            let selected = selected_index(&view.groups, state.duplicate_selected.get());
            view.groups
                .get(selected)
                .map_or(0, |group| group.tracks.len())
        },
    );
    let column = view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .flex_col()
        .gap(px(tokens::SPACE_SM))
        .p(px(tokens::SPACE_LG))
        .bg(move || palette.get().surface_row)
        .test_id("duplicate-content")
        .child(dynamic(move || {
            stage_content(model, state, focus, tracks_list).into_element()
        }));
    crate::screens::library::browse::stage_frame(palette, "duplicate-stage", column)
}

/// The stage's body: the shared empty state when there are no groups, or
/// the selected group's title, evidence and Tracks.
fn stage_content(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    tracks_list: ElementRef,
) -> AnyElement {
    let palette = state.palette;
    let projection = state.duplicates.get();
    if projection.groups.is_empty() {
        let has_folders = !state.library_paths.get().is_empty();
        let scoped = state.duplicate_scope.get().is_some();
        let kind = empty_kind(has_folders, scoped, &projection.coverage);
        return empty_block(model, state, kind).into_element();
    }
    let selected = selected_index(&projection.groups, state.duplicate_selected.get());
    let Some(group) = projection.groups.get(selected) else {
        return empty_state::state_with_glyph(palette, Icon::Music, "No group selected", || {
            "Choose a duplicate group to see its tracks.".to_owned()
        })
        .into_element();
    };
    let title = group.title.clone();
    let tip = title.clone();
    let evidence = evidence_line(group);
    view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .flex_col()
        .gap(px(tokens::SPACE_SM))
        .child(
            text(title)
                .role_headline()
                .truncate()
                .text_color(move || palette.get().ink)
                .test_id("duplicate-group-heading")
                .tooltip(text_tooltip(palette, "duplicate-heading-tooltip", tip).into_element()),
        )
        .child(
            text(evidence)
                .role_label()
                .text_color(move || palette.get().ink_2)
                .test_id("duplicate-evidence"),
        )
        .child(
            nsh_core::element::list(
                move || {
                    let view = state.duplicates.get();
                    let selected = selected_index(&view.groups, state.duplicate_selected.get());
                    view.groups
                        .get(selected)
                        .map_or(0, |group| group.tracks.len())
                },
                move |at| {
                    let index = at.index();
                    let facts = move || {
                        let view = state.duplicates.get();
                        let selected = selected_index(&view.groups, state.duplicate_selected.get());
                        let Some(group) = view.groups.get(selected) else {
                            return TrackRowView::blank(index);
                        };
                        group.tracks.get(index).map_or_else(
                            || TrackRowView::blank(index),
                            |track| track_row::track_row_of(model, track, index),
                        )
                    };
                    track_row::row_of(model, state, RowMode::Duplicate, 0, facts, focus)
                },
            )
            .estimated_item_size(px(tokens::ROW_H))
            .flex_1()
            .element_ref(&tracks_list)
            .test_id("duplicate-tracks"),
        )
        .into_element()
}

/// The shared empty state for the stage, with the copy the selected scope's
/// state calls for. Empty-state copy lives only here, never in the pane.
fn empty_block(model: Stored<UiModel>, state: UiState, kind: EmptyKind) -> impl IntoElement {
    let palette = state.palette;
    let coverage = state.duplicates.get().coverage;
    match kind {
        EmptyKind::NoFolders => empty_state::state_with_action_glyph(
            palette,
            Icon::Folder,
            "No folders in your library",
            || {
                "Add a music folder in Settings \u{2192} Library to start analyzing tracks."
                    .to_owned()
            },
            move || {
                crate::screens::settings::primary_row(
                    state,
                    "duplicate-open-settings",
                    "Open Settings",
                    move || crate::screens::settings::open_library(model, state),
                )
                .into_element()
            },
        )
        .into_element(),
        EmptyKind::NoAnalysis => {
            empty_state::state_with_glyph(palette, Icon::Music, "No duplicates checked yet", || {
                "Run Find duplicates to analyze your tracks for copies.".to_owned()
            })
            .into_element()
        }
        EmptyKind::PathScope => empty_state::state_with_glyph(
            palette,
            Icon::Folder,
            "No duplicates in this folder",
            || "Groups spanning multiple folders appear under All folders.".to_owned(),
        )
        .into_element(),
        EmptyKind::Partial => empty_state::state_with_glyph(
            palette,
            Icon::Music,
            "No duplicates found in analyzed tracks",
            move || format!("{} tracks are still pending analysis.", coverage.pending()),
        )
        .into_element(),
        EmptyKind::Complete => {
            empty_state::state_with_glyph(palette, Icon::Music, "No duplicates found", move || {
                if coverage.failed > 0 {
                    format!(
                        "All {} analyzed tracks are unique; {} failed analysis.",
                        coverage.analyzed, coverage.failed
                    )
                } else {
                    format!("All {} analyzed tracks are unique.", coverage.analyzed)
                }
            })
            .into_element()
        }
    }
}

/// The row verb dispatch for the Duplicate Tracks stage: its single column
/// runs the standard track verbs on the selected group's row. Group rows are
/// pane rows and go through `sidebar::activate`.
pub(crate) fn row_verb(
    model: Stored<UiModel>,
    state: UiState,
    row: usize,
    verb: crate::shell::actions::RowVerb,
) {
    let view = state.duplicates.get_untracked();
    let selected = selected_index(&view.groups, state.duplicate_selected.get_untracked());
    let Some(group) = view.groups.get(selected) else {
        return;
    };
    let Some(track) = group.tracks.get(row) else {
        return;
    };
    crate::shell::actions::track_verb(model, track, verb);
}
