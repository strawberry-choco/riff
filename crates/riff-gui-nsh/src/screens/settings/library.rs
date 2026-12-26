//! The Library page: the registered paths with their readable readiness,
//! watch states, Path Type choice, and Forget/Locate/Diagnostics actions,
//! the add path field, rescan, remove, Clear Library, and the Duplicate
//! detection card (library-wide coverage and the manual Fingerprint Pass
//! control).

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use nsh_base::input;
use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::fingerprint_service::FingerprintCommand;
use riff_backend::app::library_paths::{
    Availability, LibraryPaths, LocateOutcome, RelocationDraft, RelocationWork,
    build_relocation_preview, confirm_block_reason, confirm_relocation,
};
use riff_backend::app::store::LibraryPathKind;
use riff_backend::app::traits::VolumeKind;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::model::{LibraryPathView, LocateCandidateView, RelocationDraftView};
use crate::theme::Palette;
use crate::theme::motion::MotionWash;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

use super::{action_row, danger_row, primary_row, section, setting_row, status_line, switch};

/// The page.
pub fn page(model: Stored<UiModel>, state: UiState) -> AnyElement {
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XXL))
        .test_id("settings-library")
        .child(section(
            state,
            "settings-library-folders",
            "Folders",
            [
                add_row(model, state).into_element(),
                dynamic(move || path_rows(model, state)).into_element(),
                last_scan_row(state).into_element(),
            ],
        ))
        .child(section(
            state,
            "settings-library-data",
            "Library data",
            [
                setting_row(
                    state,
                    "library-rescan-row",
                    "Rescan all folders",
                    "Re-index every registered folder.",
                    action_row(state, "library-rescan-all", "Rescan all", move || {
                        rescan_all(model);
                    }),
                )
                .into_element(),
                setting_row(
                    state,
                    "library-clear-row",
                    "Clear the library",
                    "Remove every indexed track.",
                    danger_row(state, "library-clear", "Clear library", move || {
                        state.clear_confirm.set(true);
                    }),
                )
                .into_element(),
            ],
        ))
        .child(duplicates_card(model, state))
        .child(dynamic(move || clear_band(model, state)))
        .child(dynamic(move || locate_band(model, state)))
        .child(status_line(
            state.palette,
            state.settings_status.get(),
            "settings-status",
        ))
        .into_element()
}

/// The Duplicate detection card: the library-wide coverage line and the
/// manual Fingerprint Pass control with live progress and settled status.
/// Starting a pass is always the listener's explicit press — opening the
/// page never starts one. The projection is read by the pump while this page
/// shows, always for the library-wide scope.
fn duplicates_card(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    section(
        state,
        "settings-library-duplicates",
        "Duplicate detection",
        [
            dynamic(move || {
                let coverage = state.duplicates.get().coverage;
                text(crate::screens::duplicate_tracks::coverage_line(&coverage))
                    .role_label()
                    .text_color(move || palette.get().ink_2)
                    .test_id("settings-duplicate-coverage")
                    .into_element()
            })
            .into_element(),
            dynamic(move || {
                let coverage = state.duplicates.get().coverage;
                crate::screens::duplicate_tracks::pass_control(
                    model,
                    state,
                    &coverage,
                    "settings-duplicate-pass",
                    "settings-duplicate-cancel",
                    "settings-duplicate-progress",
                    crate::components::button::Density::Standard,
                )
                .into_element()
            })
            .into_element(),
            dynamic(move || {
                status_line(
                    palette,
                    state.fingerprint_status.get(),
                    "settings-duplicate-status",
                )
            })
            .into_element(),
        ],
    )
    .into_element()
}

/// The typed add field and its Add control (the N14 picker writes the same
/// field).
fn add_row(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    let palette = state.palette;
    let draft = state.library_add_draft;
    let write = draft;
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .py(px(tokens::SPACE_SM))
        .test_id("library-add-row")
        .child(crate::shell::tab_ring(
            input()
                .value(draft)
                .on_change(move |text: &str| write.set(text.to_owned()))
                .placeholder("/path/to/music")
                .test_id("library-add-path")
                .label("Folder path")
                .flex_1()
                .role_body()
                .p(px(tokens::SPACE_SM))
                .rounded(px(tokens::RADIUS_SM))
                .bg(move || palette.get().surface_2)
                .text_color(move || palette.get().ink),
            palette,
        ))
        .child(primary_row(state, "library-add", "Add folder", move || {
            add_path(model, state);
        }))
        .child(action_row(
            state,
            "library-browse",
            "Browse\u{2026}",
            move || crate::platform::library_paths::pick_folders(model, state),
        ))
}

/// The active Library Path rows, followed by the Forgotten subsection when
/// any forgotten record exists. One dynamic element rebuilds the whole list
/// when the pump publishes a new row set.
fn path_rows(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let rows = state.library_paths.get();
    let active: Vec<LibraryPathView> = rows.iter().filter(|row| !row.forgotten).cloned().collect();
    let forgotten: Vec<LibraryPathView> =
        rows.iter().filter(|row| row.forgotten).cloned().collect();

    let active_list: AnyElement = if active.is_empty() {
        view()
            .py(px(tokens::SPACE_SM))
            .child(
                text("No folders registered yet.")
                    .role_label()
                    .text_color(move || palette.get().ink_3)
                    .test_id("library-paths-empty"),
            )
            .into_element()
    } else {
        view()
            .flex_col()
            .test_id("library-paths")
            .children(
                active
                    .iter()
                    .enumerate()
                    .map(|(index, entry)| active_row(model, state, entry, index)),
            )
            .into_element()
    };

    let forgotten_list: AnyElement = if forgotten.is_empty() {
        view().into_element()
    } else {
        view()
            .flex_col()
            .gap(px(tokens::SPACE_SM))
            .test_id("library-forgotten")
            .child(
                text("Forgotten")
                    .role_label_strong()
                    .text_color(move || palette.get().ink_3)
                    .test_id("library-forgotten-heading"),
            )
            .child(
                text(
                    "Forgotten folders are excluded from matching. Their catalog rows are kept until you locate or remove them.",
                )
                .role_label()
                .text_color(move || palette.get().ink_3),
            )
            .children(
                forgotten
                    .iter()
                    .enumerate()
                    .map(|(index, entry)| forgotten_row(model, state, entry, index)),
            )
            .into_element()
    };

    view()
        .flex_col()
        .gap(px(tokens::SPACE_MD))
        .child(active_list)
        .child(forgotten_list)
        .into_element()
}

/// The label, mount path, readiness sentence, and last-seen stamp column the
/// active and forgotten rows share.
fn row_identity_column(
    state: UiState,
    entry: &LibraryPathView,
    path: &std::path::Path,
    readiness: String,
    last_seen: String,
) -> impl IntoElement {
    let palette = state.palette;
    let label = entry.label.clone();
    let mount = crate::model::display_path(path);
    view()
        .flex_1()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .child(
            text(label)
                .role_body()
                .text_color(move || palette.get().ink)
                .test_id("library-path-label"),
        )
        .child(
            text(mount)
                .role_label()
                .text_color(move || palette.get().ink_2)
                .test_id("library-path-mount"),
        )
        .child(
            text(readiness)
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("library-path-readiness"),
        )
        .child(
            text(last_seen)
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("library-path-last-seen"),
        )
}

/// The active row's action buttons: Rescan, Clear analysis, Forget, Locate
/// (only when the row is not available), Diagnostics, and Remove.
fn active_actions(
    model: Stored<UiModel>,
    state: UiState,
    entry: &LibraryPathView,
    locatable: bool,
) -> impl IntoElement {
    let path = entry.path.clone();
    let rescan_path = path.clone();
    let clear_path = path;
    let forget_entry = entry.clone();
    let locate_entry = entry.clone();
    let diagnostics_id = entry.id.clone();
    let remove_entry = entry.clone();
    let mut actions = view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .flex_wrap()
        .child(action_row(state, "library-rescan", "Rescan", move || {
            rescan_one(model, rescan_path.clone());
        }))
        .child(action_row(
            state,
            "library-clear-analysis",
            "Clear analysis data",
            move || {
                model.with(|m| {
                    m.rt.fingerprints.submit(FingerprintCommand::ClearAnalysis {
                        root: clear_path.clone(),
                    });
                });
            },
        ))
        .child(action_row(state, "library-forget", "Forget", move || {
            forget_path(model, state, forget_entry.clone());
        }));
    if locatable {
        actions = actions.child(action_row(
            state,
            "library-locate",
            "Locate\u{2026}",
            move || {
                open_locate(model, state, &locate_entry);
            },
        ));
    }
    actions
        .child(action_row(
            state,
            "library-diagnostics",
            "Diagnostics",
            move || toggle_diagnostics(state, diagnostics_id.clone()),
        ))
        .child(action_row(state, "library-remove", "Remove", move || {
            remove_path_row(model, state, remove_entry.clone());
        }))
}

/// One active Library Path row: label, last mount path, readiness sentence
/// and last-seen stamp over the Watch switch, Path Type choice with its
/// suggestion, and the row actions. The Diagnostics block renders inline
/// beneath the row when open.
fn active_row(
    model: Stored<UiModel>,
    state: UiState,
    entry: &LibraryPathView,
    index: usize,
) -> AnyElement {
    let palette = state.palette;
    let path = entry.path.clone();
    let watch_path = path.clone();
    let watching = entry.watching;
    let readiness = match &entry.watch_warning {
        Some(reason) => format!("{} \u{b7} watch failed: {reason}", entry.readiness),
        None => entry.readiness.clone(),
    };
    let last_seen = last_seen_sentence(entry.last_seen);
    let suggested = LibraryPathView::kind_label(entry.suggested_kind);
    let diagnostic_entry = entry.clone();
    let locatable = matches!(
        entry.availability,
        Some(
            Availability::Unavailable
                | Availability::Conflict { .. }
                | Availability::RelocationPending { .. }
        )
    );

    let mut row = view()
        .flex_col()
        .gap(px(tokens::SPACE_SM))
        .py(px(tokens::SPACE_SM))
        .test_id("library-path");
    if index > 0 {
        row = row
            .border_t(px(tokens::BORDER_HAIRLINE))
            .border_color(move || palette.get().line);
    }
    row.child(
        view()
            .flex_row()
            .items_center()
            .gap(px(tokens::SPACE_MD))
            .child(row_identity_column(
                state, entry, &path, readiness, last_seen,
            ))
            .child(
                text("Watch")
                    .role_label()
                    .text_color(move || palette.get().ink_3),
            )
            .child(switch(
                state,
                Cow::Borrowed("library-watch"),
                "Watch for changes",
                move || watching,
                move |on| set_watch(model, watch_path.clone(), on),
            )),
    )
    .child(
        view()
            .flex_row()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .flex_wrap()
            .child(
                text("Path Type")
                    .role_label()
                    .text_color(move || palette.get().ink_3),
            )
            .child(kind_control(model, state, entry))
            .child(
                text(format!("Suggested: {suggested}"))
                    .role_label()
                    .text_color(move || palette.get().ink_3)
                    .test_id("library-kind-suggested"),
            )
            .child(view().flex_1())
            .child(active_actions(model, state, entry, locatable)),
    )
    .child(dynamic(move || diagnostics_block(state, &diagnostic_entry)))
    .into_element()
}

/// One forgotten Library Path row: label, last mount path, last-seen stamp,
/// its state, and the Locate/Diagnostics/Remove actions.
fn forgotten_row(
    model: Stored<UiModel>,
    state: UiState,
    entry: &LibraryPathView,
    index: usize,
) -> AnyElement {
    let palette = state.palette;
    let path = entry.path.clone();
    let last_seen = last_seen_sentence(entry.last_seen);
    let locate_entry = entry.clone();
    let remove_entry = entry.clone();
    let diagnostics_entry = entry.clone();
    let diagnostics_id = entry.id.clone();

    let mut row = view()
        .flex_col()
        .gap(px(tokens::SPACE_SM))
        .py(px(tokens::SPACE_SM))
        .test_id("library-forgotten-row");
    if index > 0 {
        row = row
            .border_t(px(tokens::BORDER_HAIRLINE))
            .border_color(move || palette.get().line);
    }
    row.child(
        view()
            .flex_row()
            .items_center()
            .gap(px(tokens::SPACE_MD))
            .child(row_identity_column(
                state,
                entry,
                &path,
                entry.readiness.clone(),
                last_seen,
            ))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(tokens::SPACE_SM))
                    .flex_wrap()
                    .child(action_row(
                        state,
                        "library-locate",
                        "Locate\u{2026}",
                        move || {
                            open_locate(model, state, &locate_entry);
                        },
                    ))
                    .child(action_row(
                        state,
                        "library-diagnostics",
                        "Diagnostics",
                        move || toggle_diagnostics(state, diagnostics_id.clone()),
                    ))
                    .child(action_row(state, "library-remove", "Remove", move || {
                        remove_path_row(model, state, remove_entry.clone());
                    })),
            ),
    )
    .child(dynamic(move || {
        diagnostics_block(state, &diagnostics_entry)
    }))
    .into_element()
}

/// The three-way Path Type control: Local / Removable / Network. The selected
/// segment marks the persisted record kind; pressing another persists the
/// override and re-evaluates availability.
fn kind_control(
    model: Stored<UiModel>,
    state: UiState,
    entry: &LibraryPathView,
) -> impl IntoElement {
    let palette = state.palette;
    let path = entry.path.clone();
    let mut segments = view()
        .flex_row()
        .gap(px(tokens::SPACE_XS))
        .p(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_SM))
        .bg(move || palette.get().surface_2);
    for (kind, id) in [
        (LibraryPathKind::Local, "library-kind-local"),
        (LibraryPathKind::Removable, "library-kind-removable"),
        (LibraryPathKind::Network, "library-kind-network"),
    ] {
        let selected = entry.kind == kind;
        let path = path.clone();
        segments = segments.child(
            view()
                .on_press(move || set_kind(model, path.clone(), kind))
                .test_id(id)
                .label(format!("Path Type: {}", LibraryPathView::kind_label(kind)))
                .accessibility_state(move || AccessibilityState {
                    selected,
                    ..AccessibilityState::default()
                })
                .px(px(tokens::SPACE_MD))
                .py(px(tokens::SPACE_XS))
                .rounded(px(tokens::RADIUS_XS))
                .border(px(tokens::BORDER_HAIRLINE))
                .border_color(move || {
                    if selected {
                        palette.get().border
                    } else {
                        transparent_black()
                    }
                })
                .bg(move || {
                    if selected {
                        palette.get().surface_3
                    } else {
                        transparent_black()
                    }
                })
                .hover_wash()
                .hover(|s| s.bg(move || palette.get().row_hover))
                .child(
                    text(LibraryPathView::kind_label(kind))
                        .role_body()
                        .text_color(move || {
                            if selected {
                                palette.get().ink
                            } else {
                                palette.get().ink_2
                            }
                        }),
                ),
        );
    }
    segments
}

/// The inline Diagnostics block: observed volume identity, the record's
/// identity source/value, the computed path key, the policy in words, and
/// the advisory Path Type suggestion.
fn diagnostics_block(state: UiState, entry: &LibraryPathView) -> AnyElement {
    if state.library_diagnostics.get().as_deref() != Some(entry.id.as_str()) {
        return view().into_element();
    }
    let palette = state.palette;
    let observed = entry
        .observed_identity
        .clone()
        .unwrap_or_else(|| "none observed".to_owned());
    let identity = match &entry.identity_value {
        Some(value) => format!("{} ({value})", entry.identity_source),
        None => format!("{} (none)", entry.identity_source),
    };
    let suggested = LibraryPathView::kind_label(entry.suggested_kind);
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .p(px(tokens::SPACE_MD))
        .rounded(px(tokens::RADIUS_SM))
        .bg(move || palette.get().surface_2)
        .test_id("library-diagnostics-block")
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .child(
                    text(format!("Diagnostics \u{b7} {}", entry.label))
                        .flex_1()
                        .role_label_strong()
                        .text_color(move || palette.get().ink_2),
                )
                .child(action_row(
                    state,
                    "library-diagnostics-close",
                    "Close diagnostics",
                    move || state.library_diagnostics.set(None),
                )),
        )
        .child(
            text(format!("Observed volume: {observed}"))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("library-diagnostics-observed"),
        )
        .child(
            text(format!("Identity source: {identity}"))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("library-diagnostics-identity"),
        )
        .child(
            text(format!("Path key: {}", entry.path_key))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("library-diagnostics-path-key"),
        )
        .child(
            text(format!("Path policy: {}", entry.path_policy))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("library-diagnostics-path-policy"),
        )
        .child(
            text(format!("Suggested Path Type: {suggested}"))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("library-diagnostics-suggested"),
        )
        .into_element()
}

/// The Locate candidate chooser band: the observed volumes the volume
/// observer reports, opened from a row's Locate action and kept open until a
/// candidate is chosen or Cancel is pressed. Choosing never rewrites stored
/// paths: a candidate that pins `RelocationPending` turns the band into the
/// relocation preview, and a row already pending opens that preview directly.
fn locate_band(model: Stored<UiModel>, state: UiState) -> AnyElement {
    if let Some(draft_view) = state.library_relocation.get() {
        // Read the signals that move while a scan, analysis pass, or playback
        // operation starts or ends so the band recomputes its block reason.
        let _activity = (
            state.library_paths.get(),
            state.playback.get(),
            state.pass_progress.get(),
            state.fingerprint_running.get(),
            state.fidelity_progress.get(),
        );
        let blocked = relocation_block_reason(model, &draft_view.draft);
        return relocation_band(model, state, &draft_view, blocked);
    }
    let Some(id) = state.library_locate_row.get() else {
        return view().into_element();
    };
    let rows = state.library_paths.get();
    let Some(entry) = rows.iter().find(|row| row.id == id).cloned() else {
        return view().into_element();
    };
    let palette = state.palette;
    let candidates = state.library_locate_candidates.get();
    let options: Vec<AnyElement> = if candidates.is_empty() {
        vec![
            text("No mounted volumes found.")
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("library-locate-empty")
                .into_element(),
        ]
    } else {
        candidates
            .iter()
            .map(|candidate| {
                let candidate_path = candidate.path.clone();
                let id = entry.id.clone();
                let label = entry.label.clone();
                let line = candidate.line.clone();
                view()
                    .on_press(move || {
                        choose_locate_candidate(
                            model,
                            state,
                            id.clone(),
                            label.clone(),
                            candidate_path.clone(),
                        );
                    })
                    .test_id("library-locate-candidate")
                    .label(line.clone())
                    .px(px(tokens::SPACE_MD))
                    .py(px(tokens::SPACE_XS))
                    .rounded(px(tokens::RADIUS_XS))
                    .border(px(tokens::BORDER_HAIRLINE))
                    .border_color(move || palette.get().border)
                    .hover_wash()
                    .hover(|s| s.bg(move || palette.get().row_hover))
                    .child(text(line).role_body().text_color(move || palette.get().ink))
                    .into_element()
            })
            .collect()
    };
    view()
        .flex_col()
        .gap(px(tokens::SPACE_SM))
        .p(px(tokens::SPACE_LG))
        .rounded(px(tokens::RADIUS_MD))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().border)
        .bg(move || palette.get().surface)
        .test_id("library-locate-band")
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_MD))
                .child(
                    text(format!("Locate {}", entry.label))
                        .flex_1()
                        .role_body()
                        .text_color(move || palette.get().ink),
                )
                .child(action_row(
                    state,
                    "library-locate-cancel",
                    "Cancel",
                    move || {
                        state.library_locate_row.set(None);
                        state.library_locate_candidates.set(Arc::from([]));
                    },
                )),
        )
        .child(
            text("Choose the observed volume for this Library Path. Locating never rewrites stored paths.")
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
        .children(options)
        .into_element()
}

/// The concurrent-work gate for the open relocation preview, computed from
/// the live runtime without holding the Library Session lock.
fn relocation_block_reason(model: Stored<UiModel>, draft: &RelocationDraft) -> Option<String> {
    model.with(|m| {
        let playback = m.rt.playback.lock_or_recover();
        let work = RelocationWork {
            scans: m.rt.scans.as_ref(),
            passes: m.rt.passes.as_ref(),
            fingerprints: m.rt.fingerprints.as_ref(),
            fidelity: m.rt.fidelity.as_ref(),
            playback: &playback,
        };
        confirm_block_reason(draft, &work)
    })
}

/// The primary Confirm action of the relocation preview: dimmed and inert
/// while collisions or concurrent work block it.
fn relocation_confirm_button(
    state: UiState,
    disabled: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let palette = state.palette;
    crate::shell::tab_ring(
        view()
            .on_press(on_press)
            .test_id("library-relocation-confirm")
            .label("Confirm relocation")
            .disabled(disabled)
            .flex_row()
            .items_center()
            .justify_center()
            .px(px(tokens::SPACE_MD))
            .py(px(tokens::SPACE_SM))
            .rounded(px(tokens::RADIUS_SM))
            .bg(move || {
                if disabled {
                    palette.get().surface_3
                } else {
                    palette.get().brand_primary
                }
            })
            .child(text("Confirm relocation").role_body().text_color(move || {
                if disabled {
                    palette.get().ink_3
                } else {
                    palette.get().on_brand
                }
            })),
        palette,
    )
}

/// The open relocation preview band: old and new roots, observed volume
/// identity, candidate path identity policy, affected table counts, missing
/// destination note, blocking collisions, the disabled reason, any failed
/// confirmation error, and Confirm/Cancel.
fn relocation_band(
    model: Stored<UiModel>,
    state: UiState,
    draft_view: &RelocationDraftView,
    blocked: Option<String>,
) -> AnyElement {
    let palette = state.palette;
    let request = &draft_view.draft.request;
    let label = draft_view.label.clone();
    let disabled = !draft_view.is_confirmable() || blocked.is_some();
    let disabled_reason = blocked.or_else(|| {
        (!draft_view.is_confirmable())
            .then(|| "Resolve the collisions before confirming".to_owned())
    });

    let mut band = view()
        .flex_col()
        .gap(px(tokens::SPACE_SM))
        .p(px(tokens::SPACE_LG))
        .rounded(px(tokens::RADIUS_MD))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().border)
        .bg(move || palette.get().surface)
        .test_id("library-relocation-preview")
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_MD))
                .child(
                    text(format!("Relocation preview \u{b7} {label}"))
                        .flex_1()
                        .role_body()
                        .text_color(move || palette.get().ink),
                )
                .child(action_row(
                    state,
                    "library-relocation-cancel",
                    "Cancel",
                    move || cancel_relocation_action(model, state),
                )),
        )
        .child(
            text(format!("Old root: {}", request.old_root.display()))
                .role_label()
                .text_color(move || palette.get().ink_2)
                .test_id("library-relocation-old-root"),
        )
        .child(
            text(format!("New root: {}", request.new_root.display()))
                .role_label()
                .text_color(move || palette.get().ink_2)
                .test_id("library-relocation-new-root"),
        )
        .child(
            text(format!(
                "Volume identity: {}",
                draft_view.draft.candidate_identity
            ))
            .role_label()
            .text_color(move || palette.get().ink_2)
            .test_id("library-relocation-identity"),
        )
        .child(
            text(format!("Path policy: {}", draft_view.policy))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("library-relocation-policy"),
        );

    band = band
        .child(relocation_counts(draft_view))
        .child(relocation_collisions(draft_view, palette));
    if let Some(reason) = disabled_reason {
        band = band.child(
            text(format!("Confirm disabled: {reason}"))
                .role_label()
                .text_color(move || palette.get().error)
                .test_id("library-relocation-blocked"),
        );
    }
    if let Some(error) = &draft_view.error {
        band = band.child(
            text(format!("Relocation failed: {error}"))
                .role_label()
                .text_color(move || palette.get().error)
                .test_id("library-relocation-error"),
        );
    }

    band.child(
        view()
            .flex_row()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .child(view().flex_1())
            .child(relocation_confirm_button(state, disabled, move || {
                confirm_relocation_action(model, state);
            })),
    )
    .into_element()
}

/// The affected-table counts and missing-destination line in the relocation
/// preview band.
fn relocation_counts(draft_view: &RelocationDraftView) -> impl IntoElement {
    let preview = &draft_view.draft.preview;
    let mut counts = view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .test_id("library-relocation-counts");
    for line in [
        format!("Tracks: {}", preview.track_count),
        format!("Playlist entries: {}", preview.playlist_entry_count),
        format!("Fingerprints: {}", preview.fingerprint_count),
        format!("Fidelity: {}", preview.fidelity_count),
        format!("Duplicate edges: {}", preview.duplicate_edge_count),
    ] {
        counts = counts.child(text(line).role_label());
    }
    let missing = draft_view.missing_files_line();
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .child(counts)
        .child(
            text(missing)
                .role_label()
                .test_id("library-relocation-missing"),
        )
}

/// The collision list element, or an empty view when no collisions block
/// the preview.
fn relocation_collisions(draft_view: &RelocationDraftView, palette: Signal<Palette>) -> AnyElement {
    if draft_view.collisions.is_empty() {
        return view().into_element();
    }
    let mut collisions = view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .test_id("library-relocation-collisions")
        .child(
            text(format!("Collisions ({})", draft_view.collisions.len()))
                .role_label_strong()
                .text_color(move || palette.get().error),
        );
    for line in &draft_view.collisions {
        collisions = collisions.child(
            text(line.clone())
                .role_label()
                .text_color(move || palette.get().error),
        );
    }
    collisions.into_element()
}

/// Open the relocation preview for Library Path `id` at the observed
/// candidate root. A failed preview clears any pinned selection and reports
/// the reason through the page status line.
fn open_relocation_preview(model: Stored<UiModel>, state: UiState, id: &str, candidate: PathBuf) {
    let result = model.with(|m| {
        let library = m.rt.library.lock_or_recover();
        build_relocation_preview(
            &library.library_paths,
            m.rt.relocations.as_ref(),
            id,
            &candidate,
        )
    });
    match result {
        Ok(draft) => {
            state
                .library_relocation
                .set(Some(RelocationDraftView::new(draft)));
            state.library_locate_row.set(None);
            state.library_locate_candidates.set(Arc::from([]));
        }
        Err(error) => {
            model.with(|m| {
                let mut library = m.rt.library.lock_or_recover();
                library.library_paths.clear_relocation_candidate(id);
            });
            state.library_relocation.set(None);
            state.library_locate_row.set(None);
            state.library_locate_candidates.set(Arc::from([]));
            state.settings_status.set(Some(error));
        }
    }
}

/// Confirm the open relocation preview. Success closes the band and reports
/// the new mount in the page status; a refusal keeps the preview open with
/// the error visible so the listener can retry or cancel.
fn confirm_relocation_action(model: Stored<UiModel>, state: UiState) {
    let Some(draft_view) = state.library_relocation.get() else {
        return;
    };
    let draft = draft_view.draft.clone();
    let result = model.with(|m| {
        // Snapshot the playback session and release its lock before taking
        // the Library Session lock; no code path holds both locks at once.
        let playback = m.rt.playback.lock_or_recover().clone();
        let snapshot = m.rt.volume_observer.snapshot();
        let work = RelocationWork {
            scans: m.rt.scans.as_ref(),
            passes: m.rt.passes.as_ref(),
            fingerprints: m.rt.fingerprints.as_ref(),
            fidelity: m.rt.fidelity.as_ref(),
            playback: &playback,
        };
        let mut library = m.rt.library.lock_or_recover();
        confirm_relocation(
            &mut library.library_paths,
            m.rt.relocations.as_mut(),
            m.rt.settings.as_mut(),
            &draft,
            &work,
            &snapshot,
        )
    });
    match result {
        Ok(_) => {
            state.library_relocation.set(None);
            state.library_locate_row.set(None);
            state.library_locate_candidates.set(Arc::from([]));
            state.settings_status.set(Some(format!(
                "Relocated {} to {}",
                draft_view.label,
                draft.request.new_root.display()
            )));
        }
        Err(error) => {
            state
                .library_relocation
                .set(Some(draft_view.with_error(error)));
        }
    }
}

/// Cancel the open relocation preview: drop the session's pinned candidate
/// and close the band, leaving the Store and records untouched.
fn cancel_relocation_action(model: Stored<UiModel>, state: UiState) {
    let Some(draft_view) = state.library_relocation.get() else {
        return;
    };
    let id = draft_view.draft.library_path_id.clone();
    model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library.library_paths.clear_relocation_candidate(&id);
    });
    state.library_relocation.set(None);
    state.library_locate_row.set(None);
    state.library_locate_candidates.set(Arc::from([]));
    state
        .settings_status
        .set(Some("Relocation canceled".to_owned()));
}

/// The last-seen sentence for a row, relative to the current time.
fn last_seen_sentence(last_seen: Option<SystemTime>) -> String {
    LibraryPathView::last_seen_line(last_seen, SystemTime::now())
}

/// The fallback display name for a volume that reports no label.
fn volume_kind_label(kind: VolumeKind) -> &'static str {
    match kind {
        VolumeKind::Local => "Local",
        VolumeKind::Removable => "Removable",
        VolumeKind::Network => "Network",
        VolumeKind::Optical => "Optical",
        VolumeKind::Unknown => "Unrecognized",
    }
}

/// When the last full scan finished, as the sidebar view carries it: the
/// freshness line under the folder rows (F1).
fn last_scan_row(state: UiState) -> AnyElement {
    let palette = state.palette;
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XL))
        .py(px(tokens::SPACE_SM))
        .test_id("library-last-scan-row")
        .child(
            text("Last scan")
                .flex_1()
                .role_body()
                .text_color(move || palette.get().ink),
        )
        .child(dynamic(move || {
            text(relative_time(
                state.sidebar.get().last_scan,
                SystemTime::now(),
            ))
            .role_body()
            .text_color(move || palette.get().ink_2)
            .test_id("library-last-scan")
            .into_element()
        }))
        .into_element()
}

/// The age of a timestamp in the page's words: "just now", minutes, hours,
/// then days. A `None` stamp is a library no scan has finished over.
fn relative_time(then: Option<SystemTime>, now: SystemTime) -> String {
    crate::model::relative_age(then, now)
}

/// Clear Library's confirmation band.
fn clear_band(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    if !state.clear_confirm.get() {
        return view().into_element();
    }
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .p(px(tokens::SPACE_LG))
        .rounded(px(tokens::RADIUS_MD))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().error)
        .bg(move || palette.get().surface)
        .test_id("library-clear-band")
        .child(
            text("Clear the library? Tracks are removed; your playlists and settings stay.")
                .flex_1()
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
        .child(danger_row(
            state,
            "library-clear-confirm",
            "Clear library",
            move || clear_library(model, state),
        ))
        .child(action_row(
            state,
            "library-clear-cancel",
            "Cancel",
            move || state.clear_confirm.set(false),
        ))
        .into_element()
}

/// Add the typed path: the empty draft is this field's own refusal, and
/// everything else — the existence check, the canonical form, the dedupe and
/// the report — is the one acceptance rule the picker and the drop handler
/// share ([`crate::platform::library_paths::accept_paths`]). A refusal keeps
/// the draft so the text can be corrected.
fn add_path(model: Stored<UiModel>, state: UiState) {
    let text = state.library_add_draft.get().trim().to_owned();
    if text.is_empty() {
        state
            .settings_status
            .set(Some("Enter a folder path".to_owned()));
        return;
    }
    let added = crate::platform::library_paths::accept_paths(
        model,
        state,
        &[std::path::PathBuf::from(&text)],
    );
    if added > 0 {
        state.library_add_draft.set(String::new());
    }
}

/// The row actions: Path Type override, Forget, Locate, Diagnostics, Remove.
fn set_kind(model: Stored<UiModel>, path: PathBuf, kind: LibraryPathKind) {
    model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library
            .library_paths
            .set_kind(&path, kind, m.rt.settings.as_mut());
    });
}

fn forget_path(model: Stored<UiModel>, state: UiState, entry: LibraryPathView) {
    let forgotten = model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library
            .library_paths
            .forget(&entry.path, m.rt.settings.as_mut())
    });
    if forgotten {
        state.settings_status.set(Some(format!(
            "Forgot {} \u{b7} catalog rows kept",
            entry.label
        )));
        clear_row_transients(state, &entry.id);
    }
}

fn remove_path_row(model: Stored<UiModel>, state: UiState, entry: LibraryPathView) {
    model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library.library_paths.retire(
            &entry.path,
            m.rt.settings.as_mut(),
            m.rt.library_mutations.as_mut(),
        );
    });
    state.settings_status.set(Some(format!(
        "Removed {} and its catalog rows",
        entry.label
    )));
    clear_row_transients(state, &entry.id);
}

/// Close the page-local Diagnostics block, Locate chooser, and relocation
/// preview when they belonged to the row that just left the active list.
fn clear_row_transients(state: UiState, id: &str) {
    if state.library_diagnostics.get_untracked().as_deref() == Some(id) {
        state.library_diagnostics.set(None);
    }
    if state.library_locate_row.get_untracked().as_deref() == Some(id) {
        state.library_locate_row.set(None);
        state.library_locate_candidates.set(Arc::from([]));
    }
    if state
        .library_relocation
        .get_untracked()
        .is_some_and(|draft| draft.draft.library_path_id == id)
    {
        state.library_relocation.set(None);
    }
}

fn toggle_diagnostics(state: UiState, id: String) {
    if state.library_diagnostics.get_untracked().as_deref() == Some(id.as_str()) {
        state.library_diagnostics.set(None);
    } else {
        state.library_diagnostics.set(Some(id));
    }
}

fn open_locate(model: Stored<UiModel>, state: UiState, entry: &LibraryPathView) {
    state.library_relocation.set(None);
    if let Some(Availability::RelocationPending { candidate_path, .. }) = &entry.availability {
        open_relocation_preview(model, state, &entry.id, candidate_path.clone());
        return;
    }
    let candidates: Arc<[LocateCandidateView]> = model.with(|m| {
        let snapshot = m.rt.volume_observer.snapshot();
        snapshot
            .volumes
            .into_iter()
            .map(|volume| {
                let source = volume.identity.source.as_str();
                let value = volume.identity.value;
                let label = volume
                    .label
                    .filter(|label| !label.trim().is_empty())
                    .unwrap_or_else(|| format!("{} volume", volume_kind_label(volume.kind)));
                let line = format!(
                    "{label} \u{b7} {} \u{b7} {value} ({source})",
                    volume.mount_path.display()
                );
                LocateCandidateView {
                    path: volume.mount_path,
                    label,
                    identity: format!("{source}: {value}"),
                    line,
                }
            })
            .collect::<Vec<_>>()
            .into()
    });
    state.library_locate_candidates.set(candidates);
    state.library_locate_row.set(Some(entry.id.clone()));
}

fn choose_locate_candidate(
    model: Stored<UiModel>,
    state: UiState,
    id: String,
    label: String,
    candidate: PathBuf,
) {
    let outcome = model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library
            .library_paths
            .locate_candidate(&id, &candidate, m.rt.settings.as_mut())
    });
    let message = match outcome {
        LocateOutcome::Reapplied => {
            format!("Located {label} at {}", candidate.display())
        }
        LocateOutcome::Reenabled { root } => {
            format!("Re-enabled {label} at {}", root.display())
        }
        LocateOutcome::RelocationPending { candidate } => {
            state.library_locate_row.set(None);
            state.library_locate_candidates.set(Arc::from([]));
            open_relocation_preview(model, state, &id, candidate);
            return;
        }
        LocateOutcome::NoMatch => format!(
            "{} does not match {label}'s volume identity",
            candidate.display()
        ),
    };
    state.settings_status.set(Some(message));
    state.library_locate_row.set(None);
    state.library_locate_candidates.set(Arc::from([]));
}

fn set_watch(model: Stored<UiModel>, path: std::path::PathBuf, watching: bool) {
    model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library
            .library_paths
            .set_watch(&path, watching, m.rt.settings.as_mut());
    });
}

/// Whether a root can be rescanned right now: unknown availability (before
/// the first snapshot) and an `Available` volume are eligible; `Unavailable`,
/// `RelocationPending`, and `Conflict` roots are skipped instead of scanned.
fn root_is_available(paths: &LibraryPaths, root: &std::path::Path) -> bool {
    matches!(
        paths.availability(root),
        None | Some(Availability::Available { .. })
    )
}

fn rescan_one(model: Stored<UiModel>, path: std::path::PathBuf) {
    model.with(|m| {
        let available = {
            let library = m.rt.library.lock_or_recover();
            root_is_available(&library.library_paths, &path)
        };
        if available {
            m.rt.scans.request_manual(path);
        }
    });
}

fn rescan_all(model: Stored<UiModel>) {
    model.with(|m| {
        let paths = {
            let library = m.rt.library.lock_or_recover();
            library
                .library_paths
                .paths()
                .iter()
                .filter(|path| root_is_available(&library.library_paths, path))
                .cloned()
                .collect::<Vec<_>>()
        };
        for path in paths {
            m.rt.scans.request_manual(path);
        }
    });
}

fn clear_library(model: Stored<UiModel>, state: UiState) {
    let result = model.with(|m| {
        let removed = m.rt.library_mutations.clear_library();
        m.rt.library
            .lock_or_recover()
            .library_paths
            .clear_collection_data();
        removed
    });
    match result {
        Ok(removed) => {
            state.settings_status.set(Some(format!(
                "Cleared the library: {removed} tracks removed"
            )));
        }
        Err(e) => state.settings_status.set(Some(e.to_string())),
    }
    state.clear_confirm.set(false);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn relative_time_reads_in_the_pages_unit_steps() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let at = |secs| Some(now - Duration::from_secs(secs));
        assert_eq!(relative_time(at(59), now), "just now");
        assert_eq!(relative_time(at(60), now), "1 minute ago");
        assert_eq!(relative_time(at(120), now), "2 minutes ago");
        assert_eq!(relative_time(at(3_600), now), "1 hour ago");
        assert_eq!(relative_time(at(90_000), now), "1 day ago");
        assert_eq!(relative_time(at(200_000), now), "2 days ago");
        assert_eq!(
            relative_time(Some(now + Duration::from_secs(5)), now),
            "just now",
            "a clock-skewed future stamp never reads as negative"
        );
        assert_eq!(relative_time(None, now), "Never");
    }
}
