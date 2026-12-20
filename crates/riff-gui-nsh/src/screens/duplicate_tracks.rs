//! The Duplicate Tracks stage occupant: verified Duplicate Groups in the
//! selected scope beside the selected group's Tracks, with the scope
//! selector, the manual Fingerprint Pass control, the coverage line, the
//! shared empty states, and the stage's traversal hooks.
//!
//! The occupant replaces the active View on the stage without touching the
//! nav: [`open`] clears `duplicate_open`'s false state by writing the latest
//! projection first (scope read untracked, groups and coverage read through
//! the projection seam), so reopening shows current data on the first frame
//! even before the pump's next tick. Back, a sidebar row, a view-mode switch
//! and Escape all close it the same way — the previous occupant is still
//! under it because nothing in nav moved.

use nsh_base::{SelectItem, SelectValue, select};
use nsh_core::prelude::*;
use riff_backend::app::fingerprint_service::FingerprintCommand;
use riff_backend::app::views::{DuplicateCoverage, DuplicateGroupView, DuplicateScope};

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::components::button::{self, Density, Weight};
use crate::components::empty_state;
use crate::components::track_row::{self, RowMode, TrackRowView};
use crate::model::display_path;
use crate::shell::{Focus, Slot, reveal_focused_row};
use crate::theme::icons::Icon;
use crate::theme::motion::MotionWash;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

/// The dropdown panel's shared surface, matching the smart-list editor's.
const POPUP_CLASS: &str = "bg-popover border border-border rounded-lg shadow-lg p-1";
/// The list's own inset inside the popup.
const POPUP_LIST_CLASS: &str = "p-1";

/// Open the Duplicate Tracks stage occupant, refreshing its projection
/// immediately for the current scope so a reopen never shows the previous
/// visit's rows. Never starts a Fingerprint Pass.
pub fn open(model: Stored<UiModel>, state: UiState) {
    let scope = state
        .duplicate_scope
        .get_untracked()
        .map_or(DuplicateScope::All, DuplicateScope::Root);
    let view = model.with(|m| {
        let groups = m.rt.session_views.duplicate_groups(&scope);
        let coverage = m.rt.session_views.duplicate_coverage(&scope);
        crate::model::DuplicateView { groups, coverage }
    });
    state.duplicates.set(view);
    state.duplicate_selected.set(0);
    state.duplicate_open.set(true);
}

/// Leave the occupant, returning the stage to the previous View.
pub fn close(state: UiState) {
    state.duplicate_open.set(false);
}

/// Escape's stage-overlay layer: leave the occupant when it is showing.
pub(crate) fn dismiss_escape(_model: Stored<UiModel>, state: UiState) -> bool {
    if !state.duplicate_open.get_untracked() {
        return false;
    }
    close(state);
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
    } else if coverage.analyzed == 0
        && coverage.pending_fingerprint == coverage.total
        && coverage.pending_match == 0
        && coverage.too_short == 0
        && coverage.failed == 0
    {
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

fn empty_kind(has_folders: bool, scoped: bool, coverage: &DuplicateCoverage) -> Option<EmptyKind> {
    if !has_folders {
        return Some(EmptyKind::NoFolders);
    }
    let untouched = coverage.analyzed == 0
        && coverage.pending_fingerprint == coverage.total
        && coverage.pending_match == 0
        && coverage.too_short == 0
        && coverage.failed == 0;
    if untouched {
        return Some(EmptyKind::NoAnalysis);
    }
    if scoped {
        return Some(EmptyKind::PathScope);
    }
    if !coverage.is_complete() {
        return Some(EmptyKind::Partial);
    }
    Some(EmptyKind::Complete)
}

/// The stage: the header (title, scope, pass control, Back), the coverage
/// line, and the two-column body inside the standard stage frame.
pub fn screen(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let palette = state.palette;
    let groups_list = element_ref();
    let tracks_list = element_ref();
    reveal_focused_row(
        focus,
        groups_list,
        || 0,
        move || state.duplicates.get().groups.len(),
    );
    reveal_focused_row(
        focus,
        tracks_list,
        || 1,
        move || {
            let view = state.duplicates.get();
            let selected = selected_index(&view.groups, state.duplicate_selected.get());
            view.groups
                .get(selected)
                .map_or(0, |group| group.tracks.len())
        },
    );
    let header = view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .child(
            text("Duplicate Tracks")
                .role_headline()
                .text_color(move || palette.get().ink)
                .test_id("duplicate-title"),
        )
        .child(dynamic(move || scope_selector(model, state).into_element()))
        .child(dynamic(move || {
            let view = state.duplicates.get();
            pass_control(
                model,
                state,
                &view.coverage,
                "duplicate-pass",
                "duplicate-cancel",
                "duplicate-progress",
                Density::Compact,
            )
            .into_element()
        }))
        .child(
            button::text(
                palette,
                "duplicate-back",
                "Back",
                "Back",
                Weight::Secondary,
                Density::Dense,
                move || close(state),
            )
            .into_element(),
        );
    let coverage = dynamic(move || {
        let coverage = state.duplicates.get().coverage;
        text(coverage_line(&coverage))
            .role_label()
            .text_color(move || palette.get().ink_2)
            .test_id("duplicate-coverage")
            .into_element()
    });
    let column = view()
        .flex_1()
        .min_w(px(0.0))
        .flex_col()
        .gap(px(tokens::SPACE_MD))
        .p(px(tokens::SPACE_LG))
        .child(header)
        .child(coverage)
        .child(dynamic(move || {
            let view = state.duplicates.get();
            if view.groups.is_empty() {
                let has_folders = !state.library_paths.get().is_empty();
                let scoped = state.duplicate_scope.get().is_some();
                let kind = empty_kind(has_folders, scoped, &view.coverage);
                empty_block(model, state, kind.unwrap_or(EmptyKind::Complete)).into_element()
            } else {
                columns(model, state, focus, groups_list, tracks_list).into_element()
            }
        }));
    crate::screens::library::browse::stage_frame(model, state, "duplicate-stage", column)
}

/// The selected group's index, clamped to the current group list.
fn selected_index(groups: &[DuplicateGroupView], selected: usize) -> usize {
    if groups.is_empty() {
        0
    } else {
        selected.min(groups.len() - 1)
    }
}

/// The scope selector: All folders plus one entry per registered Library
/// Path, labelled by its display path.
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
            refresh_scope(model, state);
        })
}

/// Re-read the projection for the newly chosen scope immediately, so the
/// scope switch repaints in the same commit rather than waiting for the
/// pump's next tick.
fn refresh_scope(model: Stored<UiModel>, state: UiState) {
    let scope = state
        .duplicate_scope
        .get_untracked()
        .map_or(DuplicateScope::All, DuplicateScope::Root);
    let view = model.with(|m| {
        let groups = m.rt.session_views.duplicate_groups(&scope);
        let coverage = m.rt.session_views.duplicate_coverage(&scope);
        crate::model::DuplicateView { groups, coverage }
    });
    state.duplicates.set(view);
}

/// The scope chip the select's trigger wears: current scope word and a
/// chevron, with the test id and accessible name on the trigger itself.
fn chip(palette: Signal<crate::theme::Palette>, label: String, id: &'static str) -> View {
    view()
        .test_id(id)
        .label(label.clone())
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
/// remaining button. Shared by the stage header and the Settings card, each
/// with its own test ids.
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

/// The two-column master/detail body: Duplicate Groups on the left, the
/// selected group's Tracks on the right.
fn columns(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    groups_list: ElementRef,
    tracks_list: ElementRef,
) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_1()
        .min_h(px(0.0))
        .flex_row()
        .test_id("duplicate-columns")
        .child(
            view()
                .flex_col()
                .min_w(px(0.0))
                .flex_shrink(1.0)
                .basis(px(tokens::COLUMN_WIDTH))
                .overflow_hidden()
                .border_r(px(tokens::BORDER_HAIRLINE))
                .border_color(move || palette.get().line)
                .test_id("duplicate-groups-column")
                .child(
                    virtual_list(
                        move || state.duplicates.get().groups.len(),
                        move |at| {
                            let index = at.index();
                            group_row(model, state, focus, index)
                        },
                    )
                    .estimated_item_size(px(tokens::ROW_H))
                    .flex_1()
                    .element_ref(&groups_list)
                    .test_id("duplicate-groups"),
                ),
        )
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_col()
                .p(px(tokens::SPACE_LG))
                .test_id("duplicate-detail-column")
                .child(dynamic(move || detail(model, state, focus, tracks_list))),
        )
}

/// One Duplicate Group row: title, artist and copy count, with the raised
/// selection band on the selected group.
fn group_row(
    _model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    index: usize,
) -> impl IntoElement {
    let palette = state.palette;
    let selected = move || {
        let view = state.duplicates.get();
        selected_index(&view.groups, state.duplicate_selected.get()) == index
            && !view.groups.is_empty()
    };
    let selected_a11y = selected.clone();
    let hover_selected = selected.clone();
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
        .h(px(tokens::ROW_H))
        .flex_col()
        .justify_center()
        .gap(px(tokens::SPACE_XS))
        .px(px(tokens::SPACE_MD))
        .rounded(px(tokens::RADIUS_SM))
        .test_id("duplicate-group")
        .label(label)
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
            let selected = hover_selected.clone();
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
            focus.set(Slot::Stage {
                column: 0,
                row: index,
            });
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
        move || {
            focus.is(Slot::Stage {
                column: 0,
                row: index,
            })
        },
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

/// The selected group's detail column: the muted evidence line over the
/// standard track rows, or the shared empty state when no group is selected.
fn detail(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    tracks_list: ElementRef,
) -> AnyElement {
    let palette = state.palette;
    let projection = state.duplicates.get();
    let Some(group) = projection.groups.get(selected_index(
        &projection.groups,
        state.duplicate_selected.get(),
    )) else {
        return empty_state::state_with_glyph(palette, Icon::Music, "No group selected", || {
            "Choose a duplicate group to see its tracks.".to_owned()
        })
        .into_element();
    };
    let evidence = evidence_line(group);
    view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .flex_col()
        .gap(px(tokens::SPACE_SM))
        .child(
            text(evidence)
                .role_label()
                .text_color(move || palette.get().ink_2)
                .test_id("duplicate-evidence"),
        )
        .child(
            virtual_list(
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
                            |track| TrackRowView::of(track, index),
                        )
                    };
                    track_row::row_of(model, state, RowMode::Duplicate, 1, facts, focus)
                },
            )
            .estimated_item_size(px(tokens::ROW_H))
            .flex_1()
            .element_ref(&tracks_list)
            .test_id("duplicate-tracks"),
        )
        .into_element()
}

/// The shared empty state for the group list, with the copy the selected
/// scope's state calls for.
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

/// The row verb dispatch for the Duplicate Tracks stage: column 0 selects a
/// group, column 1 runs the standard track verbs on the selected group's
/// row.
pub(crate) fn row_verb(
    model: Stored<UiModel>,
    state: UiState,
    column: usize,
    row: usize,
    verb: crate::shell::actions::RowVerb,
) {
    use crate::shell::actions::RowVerb;
    if column == 0 {
        if matches!(verb, RowVerb::Activate) {
            let len = state.duplicates.get_untracked().groups.len();
            if row < len {
                state.duplicate_selected.set(row);
            }
        }
        return;
    }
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
