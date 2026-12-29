//! The Duplicates pane: scope, search, sort, the shared pass control, the
//! coverage and status lines, the failed-read entry, the group count, the
//! show-ignored switch and the virtualized Duplicate Group rows.

use nsh_base::{SelectItem, SelectValue, input, select};
use nsh_core::element::desktop::{MenuItem, popup_menu_at};
use nsh_core::prelude::*;
use riff_backend::domain::messages::{LibraryKey, MenusKey};
use std::sync::Arc;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::i18n::{tr, tr_args, tr_plural};
use crate::model::{DuplicateSort, display_path};
use crate::screens::duplicate_tracks::{group_label, refresh_order, refresh_projection, resolve};
use crate::shell::{Focus, reveal_focused_row};
use riff_gui_components::button::{self, Density, Weight};
use riff_gui_theme::icons::{Icon, icon};
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

/// The pane shell: the controls above a virtualized group list. The list
/// fills the remaining height so eight groups and eight thousand groups cost
/// the same row build.
pub(crate) fn pane(model: Stored<UiModel>, state: UiState, focus: Focus) -> impl IntoElement {
    let palette = state.palette;
    let list = element_ref();
    reveal_focused_row(focus, list, || 0, move || state.duplicate_order.get().len());
    crate::shell::sidebar::pane_shell(
        palette,
        "duplicates-pane",
        view()
            .flex_1()
            .min_h(px(0.0))
            .flex_col()
            .gap(px(tokens::SPACE_MD))
            .test_id("left-pane-rows")
            .child(dynamic(move || controls(model, state)))
            .child(dynamic(move || {
                let _ = state.duplicate_order.get();
                group_rows(model, state, focus, list).into_element()
            })),
    )
}

/// The pane's controls, in one dynamic block: the scope selector and pass
/// control only when Library Paths exist, then search, sort, coverage,
/// failed-read entry, group count and the ignored-groups switch.
fn controls(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let has_paths = !state.library_paths.get().is_empty();
    let scope_counts = state.duplicate_scope_counts.get();
    let coverage = state.duplicates.get().coverage;
    let failures = state.duplicates.get().failures.len();
    let mut column = view().w_full().flex_col().gap(px(tokens::SPACE_SM));
    if has_paths {
        column = column
            .child(dynamic(move || {
                scope_selector(model, state, Arc::clone(&scope_counts)).into_element()
            }))
            .child(dynamic(move || {
                let coverage = state.duplicates.get().coverage;
                crate::screens::duplicate_tracks::pass_control(
                    model,
                    state,
                    &coverage,
                    "duplicate-pass",
                    "duplicate-cancel",
                    "duplicate-progress",
                    state.duplicate_scope.get(),
                    state.duplicate_recheck_confirm,
                )
                .into_element()
            }));
    }
    if has_paths && coverage.total > 0 {
        column = column.child(
            text(crate::screens::duplicate_tracks::coverage_line(&coverage))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("duplicate-coverage"),
        );
    }
    if has_paths {
        column = column
            .child(dynamic(move || search_field(state).into_element()))
            .child(dynamic(move || sort_selector(model, state).into_element()));
    }
    if failures > 0 {
        column = column.child(
            button::text(
                palette,
                "duplicate-failures-toggle",
                tr_plural(LibraryKey::DuplicateFailedTitle, failures as u64, &[]),
                tr_plural(LibraryKey::DuplicateFailedTitle, failures as u64, &[]),
                Weight::Secondary,
                Density::Compact,
                move || {
                    state.duplicate_failures_open.update(|open| *open = !*open);
                },
            )
            .into_element(),
        );
    }
    if has_paths {
        column = column
            .child(dynamic(move || group_count(state).into_element()))
            .child(dynamic(move || ignored_switch(state).into_element()));
    }
    column.into_element()
}

/// The scope selector: All folders plus one entry per registered Library
/// Path, labelled by its display name and stored Track count. It fills the
/// pane's width.
fn scope_selector(
    model: Stored<UiModel>,
    state: UiState,
    counts: Arc<[(std::path::PathBuf, usize)]>,
) -> impl IntoElement {
    let palette = state.palette;
    let paths = state.library_paths.get();
    let current = state.duplicate_scope.get();
    let current_value = current
        .as_ref()
        .and_then(|selected| paths.iter().position(|row| &row.path == selected))
        .map_or_else(|| "all".to_owned(), |index| format!("root:{index}"));
    let current_label = current.as_ref().map_or_else(
        || tr(LibraryKey::AllFolders),
        |selected| {
            paths
                .iter()
                .find(|row| &row.path == selected)
                .map_or_else(|| display_path(selected), |row| row.label.clone())
        },
    );
    let mut items = vec![SelectItem::new("all", tr(LibraryKey::AllFolders))];
    for (index, row) in paths.iter().enumerate() {
        let count = counts
            .iter()
            .find(|(path, _)| path == &row.path)
            .map_or(0, |(_, count)| *count);

        items.push(SelectItem::new(
            format!("root:{index}"),
            tr_args(
                LibraryKey::DuplicateScopeOption,
                &[
                    ("label", row.label.clone()),
                    (
                        "count",
                        crate::screens::library::flagged::format_count(count),
                    ),
                ],
            ),
        ));
    }
    select()
        .items(items)
        .value(SelectValue::Controlled(Some(SharedString::from(
            current_value,
        ))))
        .accessibility_label(tr(LibraryKey::Scope))
        .popup_class(crate::components::POPUP_CLASS)
        .list_class(crate::components::POPUP_LIST_CLASS)
        .trigger(chip(
            palette,
            current_label,
            "duplicate-scope",
            Some(Icon::ChevronDown),
        ))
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
            state.duplicate_selected.set(None);
            state.duplicate_keep.set(None);
            state.duplicate_checked.set(Arc::from([]));
            state.duplicate_failures_open.set(false);
            refresh_projection(model, state);
        })
}

/// The search field over group title, artist and copy paths.
fn search_field(state: UiState) -> impl IntoElement {
    let palette = state.palette;
    let needle = state.duplicate_search;
    let write = needle;
    view()
        .w_full()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .child(
            icon(Icon::Search, tokens::ICON_INLINE, move || {
                palette.get().ink_3
            })
            .flex_shrink(0.0),
        )
        .child(
            input()
                .value(needle)
                .on_change(move |text: &str| {
                    write.set(text.to_owned());
                    refresh_order(state);
                })
                .placeholder(tr(LibraryKey::DuplicateSearchPlaceholder))
                .label(tr(LibraryKey::DuplicateSearchPlaceholder))
                .role(AccessibilityRole::Search)
                .flex_1()
                .role_label()
                .text_color(move || palette.get().ink)
                .test_id("duplicate-search"),
        )
}

/// The group ordering control.
fn sort_selector(_model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    let current = state.duplicate_sort.get();
    let current_value = sort_value(current);
    let label = tr(sort_label(current));
    let items = vec![
        SelectItem::new("path", tr(LibraryKey::DuplicateSortPath)),
        SelectItem::new("tracks", tr(LibraryKey::DuplicateSortTracks)),
        SelectItem::new("wasted", tr(LibraryKey::DuplicateSortWasted)),
        SelectItem::new("confidence", tr(LibraryKey::DuplicateSortConfidence)),
    ];
    select()
        .items(items)
        .value(SelectValue::Controlled(Some(SharedString::from(
            current_value,
        ))))
        .accessibility_label(tr(LibraryKey::DuplicateSort))
        .popup_class(crate::components::POPUP_CLASS)
        .list_class(crate::components::POPUP_LIST_CLASS)
        .trigger(chip(palette, label, "duplicate-sort", Some(Icon::Sort)))
        .on_change(move |value: &Option<SharedString>| {
            let Some(value) = value.as_deref() else {
                return;
            };
            state.duplicate_sort.set(match value {
                "tracks" => DuplicateSort::Tracks,
                "wasted" => DuplicateSort::Wasted,
                "confidence" => DuplicateSort::Confidence,
                _ => DuplicateSort::Path,
            });
            refresh_order(state);
        })
}

fn sort_value(sort: DuplicateSort) -> &'static str {
    match sort {
        DuplicateSort::Path => "path",
        DuplicateSort::Tracks => "tracks",
        DuplicateSort::Wasted => "wasted",
        DuplicateSort::Confidence => "confidence",
    }
}

fn sort_label(sort: DuplicateSort) -> LibraryKey {
    match sort {
        DuplicateSort::Path => LibraryKey::DuplicateSortPath,
        DuplicateSort::Tracks => LibraryKey::DuplicateSortTracks,
        DuplicateSort::Wasted => LibraryKey::DuplicateSortWasted,
        DuplicateSort::Confidence => LibraryKey::DuplicateSortConfidence,
    }
}

/// The scope and sort select's trigger: label, optional leading icon and a
/// chevron drawn from the icon set rather than a text glyph.
fn chip(
    palette: Signal<riff_gui_theme::Palette>,
    label: String,
    id: &'static str,
    trailing: Option<Icon>,
) -> View {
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
        .children(trailing.map(|trailing_icon| {
            icon(trailing_icon, tokens::ICON_MICRO, move || {
                palette.get().ink_3
            })
            .flex_shrink(0.0)
            .into_element()
        }))
}

/// The group count for the current filter, above the list.
fn group_count(state: UiState) -> impl IntoElement {
    let palette = state.palette;
    let view = state.duplicates.get();
    let show_ignored = state.duplicate_show_ignored.get();
    let shown = state.duplicate_order.get().len();
    let total = view
        .groups
        .iter()
        .filter(|group| show_ignored || !group.ignored)
        .count();
    let line = if shown == total {
        tr_plural(LibraryKey::DuplicateGroupCount, total as u64, &[])
    } else {
        tr_args(
            LibraryKey::DuplicateGroupCountFiltered,
            &[
                (
                    "shown",
                    crate::screens::library::flagged::format_count(shown),
                ),
                (
                    "total",
                    crate::screens::library::flagged::format_count(total),
                ),
            ],
        )
    };
    text(line)
        .role_label()
        .text_color(move || palette.get().ink_3)
        .test_id("duplicate-group-count")
}

/// The Show ignored switch, present only when the scope holds an ignored
/// group.
fn ignored_switch(state: UiState) -> impl IntoElement {
    let palette = state.palette;
    let ignored = state
        .duplicates
        .get()
        .groups
        .iter()
        .filter(|group| group.ignored)
        .count();
    if ignored == 0 {
        return view().into_element();
    }
    let showing = state.duplicate_show_ignored.get();
    let label = if showing {
        tr(LibraryKey::DuplicateHideIgnored)
    } else {
        tr(LibraryKey::DuplicateShowIgnored)
    };
    button::text(
        palette,
        "duplicate-show-ignored",
        label.clone(),
        label,
        Weight::Secondary,
        Density::Compact,
        move || {
            state.duplicate_show_ignored.update(|show| *show = !*show);
            refresh_order(state);
        },
    )
    .into_element()
}

/// The virtualized group list. Pressing a row selects it; a context menu
/// offers the ignore or restore verb and the first copy's reveal.
fn group_rows(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    list: ElementRef,
) -> impl IntoElement {
    let len = move || state.duplicate_order.get().len();
    nsh_core::element::list(len, move |at| {
        let visible = at.index();
        let Some(&index) = state.duplicate_order.get().get(visible) else {
            return view().into_element();
        };
        group_row(model, state, focus, visible, index).into_element()
    })
    .estimated_item_size(px(tokens::ROW_H))
    .flex_1()
    .element_ref(&list)
    .test_id("duplicate-groups")
    .role(AccessibilityRole::Listbox)
    .label(tr(LibraryKey::DuplicateGroups))
    .empty(view().into_element())
}

/// One Duplicate Group row: title and Track count, then artist and the facts
/// that tell the group apart (formats, folders, reclaimable size). The row
/// keeps the shared selected band, hover and Tab ring.
#[allow(clippy::too_many_lines)]
fn group_row(
    model: Stored<UiModel>,
    state: UiState,
    focus: Focus,
    visible: usize,
    index: usize,
) -> AnyElement {
    let palette = state.palette;
    let selected = move || {
        state
            .duplicates
            .get()
            .groups
            .get(index)
            .is_some_and(|group| state.duplicate_selected.get().as_ref() == Some(&group.key))
    };
    let selected_a11y = selected;
    let group = state.duplicates.get().groups.get(index).cloned();
    let Some(group) = group else {
        return view().into_element();
    };
    let label = group_label(&group);
    let count = tr_plural(
        LibraryKey::DuplicateTrackCount,
        group.track_count() as u64,
        &[],
    );
    let formats = if group.formats.is_empty() {
        "—".to_owned()
    } else {
        group.formats.join(" + ")
    };
    let folders = tr_plural(
        LibraryKey::DuplicateFolderCount,
        group.folder_count as u64,
        &[],
    );
    let facts = tr_args(
        LibraryKey::DuplicateGroupFacts,
        &[
            ("formats", formats.clone()),
            ("folders", folders.clone()),
            ("size", format_bytes(group.total_bytes)),
        ],
    );
    let tooltip_facts = facts.clone();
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
        .role(AccessibilityRole::Option)
        .accessibility_state(move || AccessibilityState {
            selected: selected_a11y(),
            ..AccessibilityState::default()
        })
        .selected_row(palette, selected)
        .on_press(move || {
            state.duplicate_selected.set(Some(group.key.clone()));
            state.duplicate_keep.set(None);
            state.duplicate_checked.set(Arc::from([]));
            state.duplicate_failures_open.set(false);
            focus.set(crate::shell::Slot::Sidebar(visible));
        })
        .on_context_menu(move |event: &ContextMenuEvent| {
            let Some(group) = state.duplicates.get().groups.get(index).cloned() else {
                return;
            };
            let at = event.page_position;
            let items = if group.ignored {
                vec![
                    MenuItem::new(tr(LibraryKey::DuplicateRestoreGroup)).on_select({
                        let group = group.clone();
                        move || resolve::restore_group(model, state, &group)
                    }),
                ]
            } else {
                vec![
                    MenuItem::new(tr(LibraryKey::DuplicateIgnoreGroup)).on_select({
                        let group = group.clone();
                        move || resolve::ignore_group(model, state, &group)
                    }),
                    MenuItem::new(tr(MenusKey::ItemRevealInFolder)).on_select({
                        let path = group
                            .copies
                            .first()
                            .map(|copy| copy.track.file_path.clone());
                        move || {
                            if let Some(path) = path.clone() {
                                crate::platform::duplicate_files::reveal(state, path);
                            }
                        }
                    }),
                ]
            };
            drop(popup_menu_at(items, at));
        })
        .child({
            let title_line = view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .child(
                    text(group.title.clone())
                        .flex_1()
                        .role_body()
                        .truncate()
                        .text_color(move || palette.get().ink)
                        .test_id("duplicate-group-title"),
                )
                .child(
                    text(count)
                        .role_label()
                        .tabular_nums()
                        .text_color(move || palette.get().ink_3)
                        .test_id("duplicate-group-tracks"),
                );
            if group.ignored {
                title_line.child(
                    text(tr(LibraryKey::DuplicateIgnoredTag))
                        .role_label()
                        .text_color(move || palette.get().ink_3)
                        .test_id("duplicate-group-ignored"),
                )
            } else {
                title_line
            }
        })
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .child(
                    text(group.artist.clone())
                        .flex_1()
                        .role_label()
                        .truncate()
                        .text_color(move || palette.get().ink_2)
                        .test_id("duplicate-group-artist"),
                )
                .child(
                    text(facts)
                        .role_label()
                        .truncate()
                        .text_color(move || palette.get().ink_3)
                        .test_id("duplicate-group-facts")
                        .tooltip(
                            text_tooltip(palette, "duplicate-group-facts-tooltip", tooltip_facts)
                                .into_element(),
                        ),
                ),
        );
    riff_gui_theme::ring::ring_when(
        riff_gui_theme::ring::tab_ring(row, palette),
        move || focus.is(crate::shell::Slot::Sidebar(visible)),
        palette,
    )
    .into_element()
}

use riff_gui_components::track_row::text_tooltip;

/// Format bytes as the value line's size fragment.
#[must_use]
pub(crate) fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB {
        tr_args(
            riff_backend::domain::messages::CommonKey::Megabytes,
            &[(
                "value",
                format!("{}.{}", bytes / MIB, (bytes % MIB) * 10 / MIB),
            )],
        )
    } else if bytes >= KIB {
        tr_args(
            riff_backend::domain::messages::CommonKey::Kilobytes,
            &[(
                "value",
                format!("{}.{}", bytes / KIB, (bytes % KIB) * 10 / KIB),
            )],
        )
    } else {
        tr_plural(riff_backend::domain::messages::CommonKey::Bytes, bytes, &[])
    }
}
