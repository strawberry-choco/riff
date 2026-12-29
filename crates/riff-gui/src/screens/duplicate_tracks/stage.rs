//! The Duplicates stage: the selected group as a decision surface (evidence,
//! facts, keep/ignore actions and one row per copy), the failed-fingerprint
//! review, and the scope's empty states.

use nsh_core::Checked;
use nsh_core::prelude::*;
use riff_backend::app::views::{DuplicateCopyView, DuplicateFailureView, DuplicateGroupView};
use riff_backend::domain::TrackId;
use riff_backend::domain::messages::{ComponentsKey, LibraryKey, MenusKey, ShellKey};
use std::sync::Arc;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::i18n::{tr, tr_args, tr_plural};
use crate::model::display_path;
use crate::screens::duplicate_tracks::{pass, resolve, selected_group};
use crate::shell::{Focus, reveal_focused_row};
use riff_gui_components::button::{self, Density, Weight};
use riff_gui_components::empty_state;
use riff_gui_components::track_row::text_tooltip;
use riff_gui_theme::icons::{Icon, icon};
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

/// The stage: the selected group's one-line title, evidence, decision facts,
/// action bands and virtualized copy rows, the failed-read review, or the
/// shared empty state for the scope.
pub fn screen(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let palette = state.palette;
    let list = element_ref();
    reveal_focused_row(
        focus,
        list,
        || 0,
        move || {
            if state.duplicate_failures_open.get() {
                state.duplicates.get().failures.len()
            } else {
                selected_group(&state).map_or(0, |group| group.copies.len())
            }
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
            stage_content(model, state, focus, list).into_element()
        }));
    crate::screens::library::browse::stage_frame(palette, "duplicate-stage", column)
}

/// The stage's body.
fn stage_content(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    list: ElementRef,
) -> AnyElement {
    let palette = state.palette;
    let projection = state.duplicates.get();
    let body = if state.duplicate_failures_open.get() && !projection.failures.is_empty() {
        failed_stage(model, state, list).into_element()
    } else if projection.groups.is_empty() {
        let has_folders = !state.library_paths.get().is_empty();
        let scoped = state.duplicate_scope.get().is_some();
        let kind = empty_kind(has_folders, scoped, &projection.coverage);
        empty_block(model, state, kind).into_element()
    } else if state.duplicate_order.get().is_empty() {
        no_match_block(state).into_element()
    } else if let Some(group) = selected_group(&state) {
        group_stage(model, state, focus, list, &group).into_element()
    } else {
        empty_state::state_with_glyph(
            palette,
            Icon::Music,
            tr(LibraryKey::NoGroupSelected),
            || tr(LibraryKey::NoGroupSelectedHint),
        )
        .into_element()
    };
    if state.duplicate_ignore_undo.get().is_some() {
        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex_col()
            .gap(px(tokens::SPACE_SM))
            .child(undo_band(model, state))
            .child(body)
            .into_element()
    } else {
        body
    }
}

/// One selected group: the back control, title, plain-language evidence,
/// decision facts, resolution bands and copy rows.
#[allow(clippy::too_many_lines)]
fn group_stage(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    list: ElementRef,
    group: &DuplicateGroupView,
) -> impl IntoElement {
    let group = group.clone();
    let palette = state.palette;
    let title = group.title.clone();
    let title_tip = title.clone();
    let evidence = evidence_line(&group);
    let evidence_tip = matcher_line(&group);
    let facts = group_facts(&group);
    let keep = state.duplicate_keep.get();
    let checked = state.duplicate_checked.get();
    let mut column = view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .flex_col()
        .gap(px(tokens::SPACE_SM))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .child(back_button(
                    state,
                    "duplicate-back",
                    LibraryKey::DuplicateBackToGroups,
                    move || {
                        state.duplicate_failures_open.set(false);
                        state.duplicate_keep.set(None);
                        crate::shell::tool_tabs::leave_duplicates(model, state);
                    },
                ))
                .child(
                    text(title)
                        .flex_1()
                        .role_headline()
                        .truncate()
                        .text_color(move || palette.get().ink)
                        .test_id("duplicate-group-heading")
                        .tooltip(
                            text_tooltip(palette, "duplicate-heading-tooltip", title_tip)
                                .into_element(),
                        ),
                )
                .child(
                    text(tr_plural(
                        LibraryKey::DuplicateTrackCount,
                        group.track_count() as u64,
                        &[],
                    ))
                    .role_label()
                    .tabular_nums()
                    .text_color(move || palette.get().ink_3)
                    .test_id("duplicate-group-track-count"),
                ),
        )
        .child(
            text(evidence)
                .role_label()
                .text_color(move || palette.get().ink_2)
                .test_id("duplicate-evidence")
                .tooltip(
                    text_tooltip(palette, "duplicate-evidence-tooltip", evidence_tip)
                        .into_element(),
                ),
        )
        .child(
            text(facts)
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("duplicate-group-facts-stage"),
        );
    if group.ignored {
        let group_restore = group.clone();
        column = column.child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .child(
                    text(tr(LibraryKey::DuplicateIgnoredTag))
                        .role_label()
                        .text_color(move || palette.get().ink_3),
                )
                .child(button::text(
                    palette,
                    "duplicate-restore-group",
                    tr(LibraryKey::DuplicateRestoreGroup),
                    tr(LibraryKey::DuplicateRestoreGroup),
                    Weight::Secondary,
                    Density::Compact,
                    move || resolve::restore_group(model, state, &group_restore),
                )),
        );
    } else {
        let group_ignore = group.clone();
        column = column.child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .child(button::text(
                    palette,
                    "duplicate-ignore-group",
                    tr(LibraryKey::DuplicateIgnoreGroup),
                    tr(LibraryKey::DuplicateIgnoreGroup),
                    Weight::Secondary,
                    Density::Compact,
                    move || resolve::ignore_group(model, state, &group_ignore),
                )),
        );
    }
    if let Some(keep_id) = keep.clone() {
        let group_keep = group.clone();
        if let Some(keep_copy) = group.copies.iter().find(|copy| copy.track.id == keep_id) {
            let discard: Vec<TrackId> = group
                .copies
                .iter()
                .filter(|copy| copy.track.id != keep_id)
                .map(|copy| copy.track.id.clone())
                .collect();
            let name = keep_copy
                .track
                .file_path
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
            column = column.child(
                view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .gap(px(tokens::SPACE_SM))
                    .px(px(tokens::SPACE_SM))
                    .py(px(tokens::SPACE_XS))
                    .rounded(px(tokens::RADIUS_SM))
                    .bg(move || palette.get().surface_2)
                    .test_id("duplicate-keep-band")
                    .child(
                        text(tr_plural(
                            LibraryKey::DuplicateTrashConfirm,
                            discard.len() as u64,
                            &[("keep", name)],
                        ))
                        .flex_1()
                        .role_label()
                        .text_color(move || palette.get().ink_2),
                    )
                    .child(button::text(
                        palette,
                        "duplicate-trash-confirm",
                        tr(LibraryKey::DuplicateMoveToTrash),
                        tr(LibraryKey::DuplicateMoveToTrash),
                        Weight::Secondary,
                        Density::Dense,
                        move || resolve::trash_keep(model, state, &group_keep),
                    ))
                    .child(button::text(
                        palette,
                        "duplicate-keep-cancel",
                        tr(ShellKey::SidebarCancel),
                        tr(ShellKey::SidebarCancel),
                        Weight::Secondary,
                        Density::Dense,
                        move || state.duplicate_keep.set(None),
                    )),
            );
        }
    }
    if checked.is_empty() {
        column = column.child(copy_list(
            model,
            state,
            focus,
            list,
            Arc::clone(&group.copies),
        ));
    } else {
        let group_checked = group.clone();
        column = column
            .child(
                view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .gap(px(tokens::SPACE_SM))
                    .px(px(tokens::SPACE_SM))
                    .py(px(tokens::SPACE_XS))
                    .rounded(px(tokens::RADIUS_SM))
                    .bg(move || palette.get().surface_2)
                    .test_id("duplicate-checked-band")
                    .child(
                        text(tr_plural(
                            LibraryKey::DuplicateCheckedCount,
                            checked.len() as u64,
                            &[],
                        ))
                        .flex_1()
                        .role_label()
                        .text_color(move || palette.get().ink_2),
                    )
                    .child(button::text(
                        palette,
                        "duplicate-trash-checked",
                        tr(LibraryKey::DuplicateMoveChecked),
                        tr(LibraryKey::DuplicateMoveChecked),
                        Weight::Secondary,
                        Density::Dense,
                        move || resolve::trash_checked(model, state, &group_checked),
                    ))
                    .child(button::text(
                        palette,
                        "duplicate-checked-cancel",
                        tr(LibraryKey::DuplicateClearChecked),
                        tr(LibraryKey::DuplicateClearChecked),
                        Weight::Secondary,
                        Density::Dense,
                        move || state.duplicate_checked.set(Arc::from([])),
                    )),
            )
            .child(copy_list(
                model,
                state,
                focus,
                list,
                Arc::clone(&group.copies),
            ));
    }
    column
}

/// The virtualized copy list.
fn copy_list(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    list: ElementRef,
    copies: Arc<[DuplicateCopyView]>,
) -> impl IntoElement {
    let len = copies.len();
    nsh_core::element::list(
        move || len,
        move |at| {
            let Some(copy) = copies.get(at.index()).cloned() else {
                return view().into_element();
            };
            duplicate_copy_row(model, state, focus, at.index(), copy)
        },
    )
    .estimated_item_size(px(tokens::ROW_H))
    .flex_1()
    .element_ref(&list)
    .test_id("duplicate-tracks")
}

/// One copy row: a bulk checkbox, the Keep radio, the comparison columns
/// (title, path, format, size, duration) and a reveal button.
#[allow(clippy::too_many_lines)]
fn duplicate_copy_row(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    index: usize,
    copy: DuplicateCopyView,
) -> AnyElement {
    let palette = state.palette;
    let id = copy.track.id.clone();
    let checked = {
        let id = id.clone();
        move || {
            state
                .duplicate_checked
                .get()
                .iter()
                .any(|checked| checked == &id)
        }
    };
    let keeping = {
        let id = id.clone();
        move || state.duplicate_keep.get().as_ref() == Some(&id)
    };
    let selected = {
        let id = id.clone();
        move || state.selection.get().as_ref() == Some(&id)
    };
    let selected_state = selected.clone();
    let press_id = id.clone();
    let favorite = copy.track.favorite;
    let favorite_id = id.clone();
    let focused = move || focus.is(crate::bridge::rows::row_slot(0, index));
    let format = copy
        .track
        .file_path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_uppercase)
        .unwrap_or_default();
    let size = super::pane::format_bytes(copy.source_len);
    let duration = riff_gui_components::time::duration(copy.track.duration);
    let path = display_path(&copy.track.file_path);
    let title = copy.track.metadata.display_title(&copy.track.file_path);
    let label = format!("{title}, {path}, {format}, {size}, {duration}");
    let menu_id = copy.track.id.clone();
    let reveal_path = copy.track.file_path.clone();
    let row = view()
        .w_full()
        .h(px(tokens::ROW_H))
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .px(px(tokens::SPACE_SM))
        .rounded(px(tokens::RADIUS_SM))
        .test_id("duplicate-copy")
        .label(label)
        .accessibility_state(move || AccessibilityState {
            selected: selected_state(),
            ..AccessibilityState::default()
        })
        .selected_row(palette, selected)
        .on_press(move |event: &PressEvent| {
            crate::bridge::rows::select_track(model, press_id.clone());
            if event.clicks == 2 {
                crate::menus::track::play(model, press_id.clone());
            }
        })
        .on_context_menu(move |event: &ContextMenuEvent| {
            crate::menus::track::open_track_menu(
                model,
                crate::menus::track::TrackMenuSubject {
                    id: menu_id.clone(),
                    favorite,
                    resolved: true,
                    playlist: None,
                    entry_position: None,
                },
                event.page_position,
            );
        })
        .child(favorite_cell(model, state, &favorite_id, favorite))
        .child(checked_box(state, &id, checked))
        .child(keep_button(state, &id, keeping))
        .child(
            text(title)
                .flex_grow(tokens::COLUMN_GROW[0])
                .flex_shrink(1.0)
                .basis(px(0.0))
                .role_body()
                .truncate()
                .text_color(move || palette.get().ink)
                .test_id("duplicate-copy-title"),
        )
        .child(
            text(path)
                .flex_grow(tokens::COLUMN_GROW[1])
                .flex_shrink(1.0)
                .basis(px(0.0))
                .role_label()
                .truncate()
                .text_color(move || palette.get().ink_2)
                .test_id("duplicate-copy-path"),
        )
        .child(
            text(format)
                .w(px(tokens::ROW_FORMAT_W))
                .role_label()
                .truncate()
                .text_color(move || palette.get().ink_3)
                .test_id("duplicate-copy-format"),
        )
        .child(
            text(size)
                .w(px(tokens::ROW_FORMAT_W))
                .text_right()
                .tabular_nums()
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("duplicate-copy-size"),
        )
        .child(
            text(duration)
                .w(px(tokens::ROW_DURATION_W))
                .text_right()
                .tabular_nums()
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("duplicate-copy-duration"),
        )
        .child(
            view()
                .w(px(tokens::ICON_PRIMARY))
                .h(px(tokens::ICON_PRIMARY))
                .items_center()
                .justify_center()
                .rounded(px(tokens::RADIUS_SM))
                .role(AccessibilityRole::Button)
                .label(tr(MenusKey::ItemRevealInFolder))
                .hover_wash()
                .hover(|s| s.bg(move || palette.get().surface_3))
                .on_press(move || {
                    crate::platform::duplicate_files::reveal(state, reveal_path.clone());
                })
                .test_id("duplicate-copy-reveal")
                .child(icon(Icon::FolderOpen, tokens::ICON_INLINE, move || {
                    palette.get().ink_3
                })),
        );
    riff_gui_theme::ring::ring_when(
        riff_gui_theme::ring::tab_ring(row, palette),
        focused,
        palette,
    )
    .into_element()
}

fn favorite_cell(
    model: Stored<UiModel>,
    state: UiState,
    id: &TrackId,
    favorite: bool,
) -> impl IntoElement {
    let palette = state.palette;
    let id = id.clone();
    view()
        .w(px(tokens::FAVORITE_COL_W))
        .h_full()
        .items_center()
        .justify_center()
        .role(AccessibilityRole::Checkbox)
        .accessibility_state(move || AccessibilityState {
            checked: Some(if favorite {
                Checked::True
            } else {
                Checked::False
            }),
            ..AccessibilityState::default()
        })
        .label(tr(if favorite {
            ComponentsKey::TrackFavorited
        } else {
            ComponentsKey::TrackFavoriteLabel
        }))
        .on_press(move || crate::menus::track::set_favorite(model, id.clone(), !favorite))
        .test_id("duplicate-copy-favorite")
        .child(icon(
            if favorite {
                Icon::HeartFilled
            } else {
                Icon::Heart
            },
            tokens::ICON_INLINE,
            move || {
                if favorite {
                    palette.get().ink
                } else {
                    palette.get().ink_3
                }
            },
        ))
}

fn checked_box(
    state: UiState,
    id: &TrackId,
    checked: impl Fn() -> bool + Clone + 'static,
) -> impl IntoElement {
    let palette = state.palette;
    let id = id.clone();
    let checked_now = checked.clone();
    let checked_state = checked.clone();
    view()
        .w(px(tokens::ICON_INLINE))
        .h(px(tokens::ICON_INLINE))
        .items_center()
        .justify_center()
        .rounded(px(tokens::RADIUS_XS))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().border)
        .bg(move || {
            if checked_now() {
                palette.get().surface_3
            } else {
                transparent_black()
            }
        })
        .role(AccessibilityRole::Checkbox)
        .accessibility_state(move || AccessibilityState {
            checked: Some(if checked_state() {
                Checked::True
            } else {
                Checked::False
            }),
            ..AccessibilityState::default()
        })
        .label(tr(LibraryKey::DuplicateSelectCopy))
        .on_press(move || resolve::toggle_checked(state, &id))
        .test_id("duplicate-copy-check")
        .child(when(checked, move || {
            icon(Icon::Check, tokens::ICON_MICRO, move || {
                palette.get().brand_ink
            })
        }))
        .into_element()
}

fn keep_button(
    state: UiState,
    id: &TrackId,
    keeping: impl Fn() -> bool + Clone + 'static,
) -> impl IntoElement {
    let palette = state.palette;
    let id = id.clone();
    let keeping_now = keeping.clone();
    let keeping_border = keeping.clone();
    let keeping_bg = keeping.clone();
    let keeping_text = keeping.clone();
    view()
        .px(px(tokens::SPACE_XS))
        .py(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_XS))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || {
            if keeping_border() {
                palette.get().brand_primary
            } else {
                palette.get().border
            }
        })
        .bg(move || {
            if keeping_bg() {
                palette.get().surface_3
            } else {
                transparent_black()
            }
        })
        .role(AccessibilityRole::Radio)
        .accessibility_state(move || AccessibilityState {
            checked: Some(if keeping() {
                Checked::True
            } else {
                Checked::False
            }),
            ..AccessibilityState::default()
        })
        .label(tr(LibraryKey::DuplicateKeepThisCopy))
        .on_press(move || state.duplicate_keep.set(Some(id.clone())))
        .test_id("duplicate-copy-keep")
        .child(
            text(move || {
                if keeping_text() {
                    tr(LibraryKey::DuplicateKeeping)
                } else {
                    tr(LibraryKey::DuplicateKeepThisCopy)
                }
            })
            .role_label()
            .text_color(move || {
                if keeping_now() {
                    palette.get().brand_ink
                } else {
                    palette.get().ink_3
                }
            }),
        )
}

/// The failed-fingerprint review: why the scope's unreadable Tracks failed,
/// with a retry that re-decodes exactly those Tracks.
fn failed_stage(model: Stored<UiModel>, state: UiState, list: ElementRef) -> impl IntoElement {
    let palette = state.palette;
    let failures: Arc<[DuplicateFailureView]> = state.duplicates.get().failures;
    let count = failures.len();
    let row_failures = Arc::clone(&failures);
    let scope = state.duplicate_scope.get();
    view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .flex_col()
        .gap(px(tokens::SPACE_SM))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .child(back_button(
                    state,
                    "duplicate-failures-back",
                    LibraryKey::DuplicateBackToGroups,
                    move || state.duplicate_failures_open.set(false),
                ))
                .child(
                    text(tr_plural(
                        LibraryKey::DuplicateFailedTitle,
                        count as u64,
                        &[],
                    ))
                    .flex_1()
                    .role_headline()
                    .text_color(move || palette.get().ink)
                    .test_id("duplicate-failures-title"),
                )
                .child(button::text(
                    palette,
                    "duplicate-failures-retry",
                    tr(LibraryKey::DuplicateRetryFailed),
                    tr(LibraryKey::DuplicateRetryFailed),
                    Weight::Primary,
                    Density::Compact,
                    move || {
                        pass::submit_pass(model, scope.clone(), true);
                        state.duplicate_failures_open.set(false);
                    },
                )),
        )
        .child(
            text(tr(LibraryKey::DuplicateFailedHint))
                .role_label()
                .text_color(move || palette.get().ink_2),
        )
        .child(
            nsh_core::element::list(
                move || count,
                move |at| {
                    let Some(failure) = row_failures.get(at.index()) else {
                        return view().into_element();
                    };
                    let reason = failure
                        .error
                        .clone()
                        .unwrap_or_else(|| tr(LibraryKey::DuplicateFailedNoReason));
                    text(tr_args(
                        LibraryKey::DuplicateFailedRow,
                        &[("path", failure.path.0.clone()), ("reason", reason)],
                    ))
                    .h(px(tokens::ROW_H))
                    .role_label()
                    .truncate()
                    .text_color(move || palette.get().ink_2)
                    .test_id("duplicate-failure-row")
                    .into_element()
                },
            )
            .estimated_item_size(px(tokens::ROW_H))
            .flex_1()
            .element_ref(&list)
            .test_id("duplicate-failures"),
        )
}

/// The scope's empty states. Each says what to do next.
enum EmptyKind {
    NoFolders,
    NoAnalysis,
    PathScope,
    Partial,
    Complete,
}

fn empty_kind(
    has_folders: bool,
    scoped: bool,
    coverage: &riff_backend::app::views::DuplicateCoverage,
) -> EmptyKind {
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

fn empty_block(model: Stored<UiModel>, state: UiState, kind: EmptyKind) -> impl IntoElement {
    let palette = state.palette;
    let coverage = state.duplicates.get().coverage;
    match kind {
        EmptyKind::NoFolders => empty_state::state_with_action_glyph(
            palette,
            Icon::Folder,
            tr(LibraryKey::NoFoldersInLibrary),
            || tr(LibraryKey::NoFoldersInLibraryHint),
            move || {
                crate::screens::settings::primary_row(
                    state,
                    "duplicate-open-settings",
                    LibraryKey::OpenSettings,
                    move || crate::screens::settings::open_library(model, state),
                )
                .into_element()
            },
        )
        .into_element(),
        EmptyKind::NoAnalysis => empty_state::state_with_glyph(
            palette,
            Icon::Music,
            tr(LibraryKey::NoDuplicatesCheckedYet),
            || tr(LibraryKey::NoDuplicatesCheckedHint),
        )
        .into_element(),
        EmptyKind::PathScope => empty_state::state_with_glyph(
            palette,
            Icon::Folder,
            tr(LibraryKey::NoDuplicatesInFolder),
            || tr(LibraryKey::NoDuplicatesInFolderHint),
        )
        .into_element(),
        EmptyKind::Partial => empty_state::state_with_glyph(
            palette,
            Icon::Music,
            tr(LibraryKey::NoDuplicatesInAnalyzedTracks),
            move || {
                tr_plural(
                    LibraryKey::PendingAnalysisTracks,
                    coverage.pending() as u64,
                    &[],
                )
            },
        )
        .into_element(),
        EmptyKind::Complete => empty_state::state_with_glyph(
            palette,
            Icon::Music,
            tr(LibraryKey::NoDuplicatesFound),
            move || {
                if coverage.failed > 0 {
                    let failed =
                        tr_plural(LibraryKey::FailedAnalysisCount, coverage.failed as u64, &[]);
                    tr_plural(
                        LibraryKey::AllAnalyzedUniqueFailed,
                        coverage.analyzed as u64,
                        &[("failed", failed)],
                    )
                } else {
                    tr_plural(LibraryKey::AllAnalyzedUnique, coverage.analyzed as u64, &[])
                }
            },
        )
        .into_element(),
    }
}

fn no_match_block(state: UiState) -> impl IntoElement {
    let palette = state.palette;
    let query = state.duplicate_search.get();
    empty_state::state_with_action_glyph(
        palette,
        Icon::Search,
        tr_args(LibraryKey::DuplicateNoSearchMatch, &[("query", query)]),
        || tr(LibraryKey::DuplicateNoSearchMatchHint),
        move || {
            crate::screens::settings::primary_row(
                state,
                "duplicate-clear-search",
                LibraryKey::DuplicateClearSearch,
                move || {
                    state.duplicate_search.set(String::new());
                    super::refresh_order(state);
                },
            )
            .into_element()
        },
    )
}

fn undo_band(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .w_full()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .px(px(tokens::SPACE_SM))
        .py(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_SM))
        .bg(move || palette.get().surface_2)
        .test_id("duplicate-ignore-undo")
        .child(
            text(tr(LibraryKey::DuplicateIgnoredNotice))
                .flex_1()
                .role_label()
                .text_color(move || palette.get().ink_2),
        )
        .child(button::text(
            palette,
            "duplicate-undo",
            tr(LibraryKey::DuplicateUndo),
            tr(LibraryKey::DuplicateUndo),
            Weight::Secondary,
            Density::Dense,
            move || resolve::undo_ignore(model, state),
        ))
}

fn back_button(
    state: UiState,
    id: &'static str,
    label: LibraryKey,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let palette = state.palette;
    view()
        .w(px(tokens::ICON_PRIMARY))
        .h(px(tokens::ICON_PRIMARY))
        .items_center()
        .justify_center()
        .rounded(px(tokens::RADIUS_SM))
        .role(AccessibilityRole::Button)
        .label(tr(label))
        .hover_wash()
        .hover(|s| s.bg(move || palette.get().surface_3))
        .on_press(on_press)
        .test_id(id)
        .child(icon(Icon::ArrowLeft, tokens::ICON_INLINE, move || {
            palette.get().ink_2
        }))
}

/// The plain-language evidence sentence.
#[must_use]
pub fn evidence_line(group: &DuplicateGroupView) -> String {
    tr_plural(
        LibraryKey::DuplicateEvidence,
        group.track_count() as u64,
        &[],
    )
}

/// The matcher numbers, moved off the decision surface into the evidence
/// tooltip.
#[must_use]
pub fn matcher_line(group: &DuplicateGroupView) -> String {
    tr_args(
        LibraryKey::MatchEvidence,
        &[
            ("confidence", format!("{:.0}", group.confidence * 100.0)),
            ("overlap", format!("{:.0}", group.overlap_ratio * 100.0)),
        ],
    )
}

/// The group's decision facts: formats, distinct folders and total size.
#[must_use]
pub fn group_facts(group: &DuplicateGroupView) -> String {
    let formats = if group.formats.is_empty() {
        "—".to_owned()
    } else {
        group.formats.join(" + ")
    };
    tr_args(
        LibraryKey::DuplicateGroupFacts,
        &[
            ("formats", formats),
            (
                "folders",
                tr_plural(
                    LibraryKey::DuplicateFolderCount,
                    group.folder_count as u64,
                    &[],
                ),
            ),
            ("size", super::pane::format_bytes(group.total_bytes)),
        ],
    )
}
