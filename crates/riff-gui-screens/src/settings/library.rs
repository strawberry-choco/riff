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
    Availability, LibraryPathActionError, LibraryPaths, LocateOutcome, RelocationDraft,
};
use riff_backend::app::relocation_service::RelocationPreviewRequest;
use riff_backend::app::store::LibraryPathKind;
use riff_backend::app::traits::VolumeKind;
use riff_backend::domain::messages::{DetailMessage, SettingsKey, ShellKey};

use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::{RelocationPending, UiState};
use riff_gui_model::i18n::{error_text, tr, tr_args};
use riff_gui_model::intent::PlatformIntent;
use riff_gui_model::{LibraryPathView, LocateCandidateView, RelocationDraftView};
use riff_gui_theme::Palette;
use riff_gui_theme::icons::{Icon, icon};
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

use riff_backend::app::state::LoadProfile;

use super::{
    Choice, action_row, choice_card, danger_row, primary_row, section, setting_row, status_line,
    switch,
};

/// The Background load card: the profile that caps background scans and
/// analysis — Light, Balanced (the default), High, or Full. The card's copy
/// states the one promise the profile makes: it never limits playback.
fn load_card(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let selected = move || {
        let _ = state.settings.get();
        model.with(|m| m.rt.library.lock_or_recover().load_prefs.profile)
    };
    let choose = move |profile: LoadProfile| {
        move || {
            model.with(|m| {
                m.rt.library.lock_or_recover().load_prefs.profile = profile;
            });
        }
    };
    choice_card(
        state,
        "settings-load-profile",
        SettingsKey::LibraryLoadProfile,
        SettingsKey::LibraryLoadProfileDetail,
        LoadProfile::ALL.map(|profile| {
            Choice::new(
                profile_id(profile),
                profile_label(profile),
                selected() == profile,
                choose(profile),
            )
        }),
    )
    .into_element()
}

/// The stable test-id slug of a Background load option.
fn profile_id(profile: LoadProfile) -> &'static str {
    match profile {
        LoadProfile::Light => "light",
        LoadProfile::Balanced => "balanced",
        LoadProfile::High => "high",
        LoadProfile::Full => "full",
    }
}

/// The one-word name each Background load option reads as, matching the
/// spec's vocabulary.
fn profile_label(profile: LoadProfile) -> SettingsKey {
    match profile {
        LoadProfile::Light => SettingsKey::LibraryLoadLight,
        LoadProfile::Balanced => SettingsKey::LibraryLoadBalanced,
        LoadProfile::High => SettingsKey::LibraryLoadHigh,
        LoadProfile::Full => SettingsKey::LibraryLoadFull,
    }
}

/// The page.
pub fn page(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let mut folder_rows = vec![
        add_row(model, state).into_element(),
        dynamic(move || path_rows(model, state)).into_element(),
    ];
    if !state.scanning_roots.get().is_empty() {
        folder_rows.push(cancel_scans_row(model, state).into_element());
    }
    folder_rows.push(last_scan_row(state).into_element());
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XXL))
        .test_id("settings-library")
        .child(section(
            state,
            "settings-library-folders",
            ShellKey::SidebarLibraryFolders,
            folder_rows,
        ))
        .child(dynamic(move || relocation_pending_line(state)))
        .child(dynamic(move || locate_band(model, state)))
        .child(load_card(model, state))
        .child(section(
            state,
            "settings-library-data",
            SettingsKey::LibraryLibraryData,
            [
                setting_row(
                    state,
                    "library-rescan-row",
                    SettingsKey::LibraryRescanAllLabel,
                    SettingsKey::LibraryRescanAllDetail,
                    action_row(
                        state,
                        "library-rescan-all",
                        SettingsKey::LibraryRescanAllAction,
                        move || {
                            rescan_all(model);
                        },
                    ),
                )
                .into_element(),
                setting_row(
                    state,
                    "library-clear-row",
                    SettingsKey::LibraryClearLibraryLabel,
                    SettingsKey::LibraryClearLibraryDetail,
                    danger_row(
                        state,
                        "library-clear",
                        SettingsKey::LibraryClearLibraryAction,
                        move || {
                            state.clear_confirm.set(true);
                        },
                    ),
                )
                .into_element(),
            ],
        ))
        .child(duplicates_card(model, state))
        .child(dynamic(move || clear_band(model, state)))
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
        SettingsKey::LibraryDuplicates,
        [
            dynamic(move || {
                let coverage = state.duplicates.get().coverage;
                text(crate::duplicate_tracks::coverage_line(&coverage))
                    .role_label()
                    .text_color(move || palette.get().ink_2)
                    .test_id("settings-duplicate-coverage")
                    .into_element()
            })
            .into_element(),
            dynamic(move || {
                let coverage = state.duplicates.get().coverage;
                crate::duplicate_tracks::pass_control(
                    model,
                    state,
                    &coverage,
                    "settings-duplicate-pass",
                    "settings-duplicate-cancel",
                    "settings-duplicate-progress",
                    None,
                    state.settings_recheck_confirm,
                )
                .into_element()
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
        .child(riff_gui_theme::ring::tab_ring(
            input()
                .value(draft)
                .on_change(move |text: &str| write.set(text.to_owned()))
                .placeholder(tr(SettingsKey::LibraryAddPathPlaceholder))
                .test_id("library-add-path")
                .label(tr(SettingsKey::LibraryFolderPath))
                .flex_1()
                .role_body()
                .p(px(tokens::SPACE_SM))
                .rounded(px(tokens::RADIUS_SM))
                .bg(move || palette.get().surface_2)
                .text_color(move || palette.get().ink),
            palette,
        ))
        .child(primary_row(
            state,
            "library-add",
            SettingsKey::LibraryAddFolder,
            move || {
                add_path(model, state);
            },
        ))
        .child(action_row(
            state,
            "library-browse",
            SettingsKey::LibraryBrowse,
            move || {
                riff_gui_bridge::intent::apply(
                    model,
                    state,
                    &riff_gui_model::intent::TrackMenuIntent::PickFolders,
                );
            },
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
                text(tr(SettingsKey::LibraryNoFolders))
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
                text(tr(SettingsKey::LibraryForgotten))
                    .role_label_strong()
                    .text_color(move || palette.get().ink_3)
                    .test_id("library-forgotten-heading"),
            )
            .child(
                text(tr(SettingsKey::LibraryForgottenHelp))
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
    let mount = riff_gui_model::display_path(path);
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

/// The active row's action buttons: Rescan, Cancel while this root is
/// scanning, Clear analysis, Forget, Locate (only when the row is not
/// available), Diagnostics, and Remove.
fn active_actions(
    model: Stored<UiModel>,
    state: UiState,
    entry: &LibraryPathView,
    locatable: bool,
) -> impl IntoElement {
    let path = entry.path.clone();
    let rescan_path = path.clone();
    let cancel_path = path.clone();
    let clear_path = path;
    let forget_entry = entry.clone();
    let locate_entry = entry.clone();
    let diagnostics_entry = entry.clone();
    let remove_entry = entry.clone();
    let scanning = state
        .scanning_roots
        .get()
        .iter()
        .any(|root| root == &entry.path);
    let mut actions = view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .flex_wrap()
        .child(action_row(
            state,
            "library-rescan",
            SettingsKey::LibraryRescan,
            move || {
                rescan_one(model, rescan_path.clone());
            },
        ));
    if scanning {
        actions = actions.child(action_row(
            state,
            "library-cancel-scan",
            ShellKey::SidebarCancel,
            move || {
                model.with(|m| {
                    m.rt.scans.cancel_root(&cancel_path);
                });
            },
        ));
    }
    actions = actions
        .child(action_row(
            state,
            "library-clear-analysis",
            SettingsKey::LibraryClearAnalysis,
            move || {
                model.with(|m| {
                    m.rt.fingerprints.submit(FingerprintCommand::ClearAnalysis {
                        root: clear_path.clone(),
                    });
                });
            },
        ))
        .child(action_row(
            state,
            "library-forget",
            SettingsKey::LibraryForget,
            move || {
                forget_path(model, state, forget_entry.clone());
            },
        ));
    if locatable {
        actions = actions.child(action_row(
            state,
            "library-locate",
            SettingsKey::LibraryLocate,
            move || {
                open_locate(model, state, &locate_entry);
            },
        ));
    }
    actions
        .child(action_row(
            state,
            "library-diagnostics",
            SettingsKey::LibraryDiagnostics,
            move || toggle_diagnostics(state, &diagnostics_entry),
        ))
        .child(action_row(
            state,
            "library-remove",
            SettingsKey::LibraryRemove,
            move || {
                remove_path_row(model, state, remove_entry.clone());
            },
        ))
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
        Some(reason) => tr_args(
            SettingsKey::LibraryWatchFailed,
            &[
                ("status", entry.readiness.clone()),
                ("reason", reason.clone()),
            ],
        ),
        None => entry.readiness.clone(),
    };
    let last_seen = LibraryPathView::last_seen_line(entry.last_seen, SystemTime::now());
    let suggested = tr(LibraryPathView::kind_label(entry.suggested_kind));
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
                text(tr(SettingsKey::LibraryWatch))
                    .role_label()
                    .text_color(move || palette.get().ink_3),
            )
            .child(switch(
                state,
                Cow::Borrowed("library-watch"),
                SettingsKey::LibraryWatchForChanges,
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
                text(tr(SettingsKey::LibraryPathType))
                    .role_label()
                    .text_color(move || palette.get().ink_3),
            )
            .child(kind_control(model, state, entry))
            .child(
                text(tr_args(
                    SettingsKey::LibrarySuggested,
                    &[("suggested", suggested)],
                ))
                .role_label()
                .text_color(move || palette.get().ink_3)
                .test_id("library-kind-suggested"),
            )
            .child(view().flex_1())
            .child(active_actions(model, state, entry, locatable)),
    )
    .child(dynamic(move || {
        diagnostics_block(model, state, &diagnostic_entry)
    }))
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
    let last_seen = LibraryPathView::last_seen_line(entry.last_seen, SystemTime::now());
    let locate_entry = entry.clone();
    let remove_entry = entry.clone();
    let diagnostics_entry = entry.clone();
    let toggle_entry = entry.clone();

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
                        SettingsKey::LibraryLocate,
                        move || {
                            open_locate(model, state, &locate_entry);
                        },
                    ))
                    .child(action_row(
                        state,
                        "library-diagnostics",
                        SettingsKey::LibraryDiagnostics,
                        move || toggle_diagnostics(state, &toggle_entry),
                    ))
                    .child(action_row(
                        state,
                        "library-remove",
                        SettingsKey::LibraryRemove,
                        move || {
                            remove_path_row(model, state, remove_entry.clone());
                        },
                    )),
            ),
    )
    .child(dynamic(move || {
        diagnostics_block(model, state, &diagnostics_entry)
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
                .label(tr_args(
                    SettingsKey::LibraryPathTypeAria,
                    &[("kind", tr(LibraryPathView::kind_label(kind)))],
                ))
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
                    text(tr(LibraryPathView::kind_label(kind)))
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

/// The inline Diagnostics block: the verdict first, the Registered and
/// Observed identity pair, the technical details (path key and policy)
/// collapsed behind a disclosure, the Network identity editor for Network
/// rows, and the Collection marker opt-in for Removable rows.
fn diagnostics_block(
    model: Stored<UiModel>,
    state: UiState,
    entry: &LibraryPathView,
) -> AnyElement {
    if state.library_diagnostics.get().as_deref() != Some(entry.id.as_str()) {
        return view().into_element();
    }
    let palette = state.palette;
    let registered = LibraryPathView::registered_identity_line(
        entry.identity_source,
        entry.identity_value.as_deref(),
    );
    let observed = LibraryPathView::observed_identity_line(entry.observed_identity.as_ref());
    let verdict = LibraryPathView::verdict_line(entry.availability.as_ref());
    let mut block = view()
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
                    text(tr_args(
                        SettingsKey::LibraryDiagnosticsHeading,
                        &[("label", entry.label.clone())],
                    ))
                    .flex_1()
                    .role_label_strong()
                    .text_color(move || palette.get().ink_2),
                )
                .child(action_row(
                    state,
                    "library-diagnostics-close",
                    SettingsKey::LibraryCloseDiagnostics,
                    move || state.library_diagnostics.set(None),
                )),
        );
    if !verdict.is_empty() {
        block = block.child(diagnostics_verdict(model, state, entry, verdict));
    }
    block = block
        .child(diagnostics_fact_row(
            palette,
            SettingsKey::LibraryDiagnosticsRegistered,
            registered,
            "library-diagnostics-registered",
        ))
        .child(diagnostics_fact_row(
            palette,
            SettingsKey::LibraryDiagnosticsObserved,
            observed,
            "library-diagnostics-observed",
        ))
        .child(diagnostics_technical_details(state, palette, entry));

    if entry.kind == LibraryPathKind::Network {
        block = block.child(network_identity_row(model, state, entry, palette));
    }
    block = block.child(marker_row(model, state, entry, palette));
    block.into_element()
}

/// The Diagnostics verdict row: the next step for a missing or conflicting
/// volume, the relocation preview for a moved volume, and identity
/// confirmation for an available one. The action reuses the row's Locate
/// handler or opens the existing relocation preview directly.
fn diagnostics_verdict(
    model: Stored<UiModel>,
    state: UiState,
    entry: &LibraryPathView,
    verdict: String,
) -> impl IntoElement {
    let palette = state.palette;
    let row = view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .test_id("library-diagnostics-verdict-row")
        .child(
            text(verdict)
                .flex_1()
                .role_body()
                .text_color(move || palette.get().ink)
                .test_id("library-diagnostics-verdict"),
        );
    match &entry.availability {
        Some(Availability::Unavailable | Availability::Conflict { .. }) => {
            let locate_entry = entry.clone();
            row.child(action_row(
                state,
                "library-diagnostics-locate",
                SettingsKey::LibraryLocate,
                move || open_locate(model, state, &locate_entry),
            ))
        }
        Some(Availability::RelocationPending { candidate_path, .. }) => {
            let relocation_id = entry.id.clone();
            let candidate_path = candidate_path.clone();
            row.child(action_row(
                state,
                "library-diagnostics-open-relocation",
                SettingsKey::LibraryOpenRelocationPreview,
                move || {
                    open_relocation_preview(model, state, &relocation_id, candidate_path.clone());
                },
            ))
        }
        _ => row,
    }
}

/// One Diagnostics identity fact: the row label in muted ink and the composed
/// identity value beside it. `id` names the value's text node.
fn diagnostics_fact_row(
    palette: Signal<Palette>,
    label: SettingsKey,
    value: String,
    id: &'static str,
) -> impl IntoElement {
    view()
        .flex_row()
        .gap(px(tokens::SPACE_MD))
        .child(
            text(tr(label))
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
        .child(
            text(value)
                .role_label()
                .text_color(move || palette.get().ink_2)
                .test_id(id),
        )
}

/// The Diagnostics technical details: the computed path key and the policy
/// phrase behind a disclosure that starts collapsed on every Diagnostics
/// open.
fn diagnostics_technical_details(
    state: UiState,
    palette: Signal<Palette>,
    entry: &LibraryPathView,
) -> impl IntoElement {
    let expanded = move || state.library_diagnostics_technical.get();
    let toggle = view()
        .on_press(move || {
            state
                .library_diagnostics_technical
                .update(|open| *open = !*open);
        })
        .test_id("library-diagnostics-technical-toggle")
        .label(move || tr(SettingsKey::LibraryDiagnosticsTechnicalDetails))
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XS))
        .hover_wash()
        .hover(|s| s.bg(move || palette.get().row_hover))
        .child(dynamic(move || {
            let glyph = if expanded() {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            icon(glyph, tokens::ICON_INLINE, move || palette.get().ink_3).into_element()
        }))
        .child(
            text(tr(SettingsKey::LibraryDiagnosticsTechnicalDetails))
                .role_label()
                .text_color(move || palette.get().ink_3),
        );
    let toggle = riff_gui_theme::ring::tab_ring(toggle, palette);
    let path_key = entry.path_key.clone();
    let path_policy = entry.path_policy.clone();
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .child(toggle)
        .child(dynamic(move || {
            if !expanded() {
                return view().into_element();
            }
            view()
                .flex_col()
                .gap(px(tokens::SPACE_XS))
                .child(
                    text(tr_args(
                        SettingsKey::LibraryDiagnosticsPathKey,
                        &[("key", path_key.clone())],
                    ))
                    .role_label()
                    .text_color(move || palette.get().ink_3)
                    .test_id("library-diagnostics-path-key"),
                )
                .child(
                    text(tr_args(
                        SettingsKey::LibraryDiagnosticsPolicy,
                        &[("policy", path_policy.clone())],
                    ))
                    .role_label()
                    .text_color(move || palette.get().ink_3)
                    .test_id("library-diagnostics-path-policy"),
                )
                .into_element()
        }))
}

/// The Network identity editor row in Diagnostics: a text input plus Save
/// identity / Clear actions.
fn network_identity_row(
    model: Stored<UiModel>,
    state: UiState,
    entry: &LibraryPathView,
    palette: Signal<Palette>,
) -> impl IntoElement {
    let draft = state.library_network_identity_draft;
    let write = draft;
    let save_path = entry.path.clone();
    let clear_path = entry.path.clone();
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .flex_wrap()
        .child(riff_gui_theme::ring::tab_ring(
            input()
                .value(draft)
                .on_change(move |text: &str| write.set(text.to_owned()))
                .placeholder(tr(SettingsKey::LibraryNetworkPathPlaceholder))
                .test_id("library-network-identity-input")
                .label(tr(SettingsKey::LibraryNetworkIdentity))
                .flex_1()
                .role_body()
                .p(px(tokens::SPACE_SM))
                .rounded(px(tokens::RADIUS_SM))
                .bg(move || palette.get().surface)
                .text_color(move || palette.get().ink),
            palette,
        ))
        .child(action_row(
            state,
            "library-network-identity-save",
            SettingsKey::LibrarySaveIdentity,
            move || save_network_identity(model, state, save_path.clone()),
        ))
        .child(action_row(
            state,
            "library-network-identity-clear",
            SettingsKey::LibraryClear,
            move || clear_network_identity(model, state, clear_path.clone()),
        ))
}

/// The Collection marker opt-in row in Diagnostics: a switch for Removable
/// rows and an explanatory label for every other kind.
fn marker_row(
    model: Stored<UiModel>,
    state: UiState,
    entry: &LibraryPathView,
    palette: Signal<Palette>,
) -> AnyElement {
    if entry.kind == LibraryPathKind::Removable {
        let marker_path = entry.path.clone();
        let marker_enabled = entry.marker_opt_in;
        return view()
            .flex_row()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .child(
                text(tr(SettingsKey::LibraryCollectionMarker))
                    .role_label()
                    .text_color(move || palette.get().ink_2),
            )
            .child(switch(
                state,
                Cow::Borrowed("library-marker-toggle"),
                SettingsKey::LibraryCollectionMarker,
                move || marker_enabled,
                move |on| set_marker(model, state, marker_path.clone(), on),
            ))
            .child(
                text(tr(SettingsKey::LibraryMarkerHelp))
                    .role_label()
                    .text_color(move || palette.get().ink_3)
                    .test_id("library-marker-help"),
            )
            .into_element();
    }
    text(tr(SettingsKey::LibraryMarkerUnavailable))
        .role_label()
        .text_color(move || palette.get().ink_3)
        .test_id("library-marker-disabled")
        .into_element()
}

/// The background relocation job's pending line (`Preparing preview…` /
/// `Relocating…`) shown while the worker finishes the job.
fn relocation_pending_line(state: UiState) -> AnyElement {
    let Some(pending) = state.library_relocation_pending.get() else {
        return view().into_element();
    };
    text(tr(pending.message()))
        .role_label()
        .text_color(move || state.palette.get().ink_3)
        .test_id("library-relocation-pending")
        .into_element()
}

/// Save the Network identity draft for a Network Library Path; an empty
/// draft clears the configured identity back to path-only matching.
fn save_network_identity(model: Stored<UiModel>, state: UiState, path: PathBuf) {
    let text = state.library_network_identity_draft.get().trim().to_owned();
    let identity = (!text.is_empty()).then_some(text);
    let result = model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library
            .library_paths
            .set_network_identity(&path, identity, m.rt.settings.as_mut())
    });
    match result {
        Ok(()) => state
            .settings_status
            .set(Some(tr(SettingsKey::LibrarySavedNetworkIdentity))),
        Err(error) => state
            .settings_status
            .set(Some(library_path_action_error(&error))),
    }
}

fn clear_network_identity(model: Stored<UiModel>, state: UiState, path: PathBuf) {
    state.library_network_identity_draft.set(String::new());
    let result = model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library
            .library_paths
            .set_network_identity(&path, None, m.rt.settings.as_mut())
    });
    match result {
        Ok(()) => state
            .settings_status
            .set(Some(tr(SettingsKey::LibraryClearedNetworkIdentity))),
        Err(error) => state
            .settings_status
            .set(Some(library_path_action_error(&error))),
    }
}

fn set_marker(model: Stored<UiModel>, state: UiState, path: PathBuf, enabled: bool) {
    let result = if enabled {
        let prepared = model.with(|m| {
            let library = m.rt.library.lock_or_recover();
            library.library_paths.prepare_marker_opt_in(&path)
        });
        match prepared {
            Ok(prepared) => {
                // The explicit opt-in file write runs outside the Library
                // Session lock; no observer call happens on a snapshot read.
                let observer = model.with(|m| Arc::clone(&m.rt.volume_observer));
                match observer.write_collection_marker(&prepared.mount_path, &prepared.record_id) {
                    Ok(()) => model.with(|m| {
                        let mut library = m.rt.library.lock_or_recover();
                        library.library_paths.commit_marker_opt_in(
                            &path,
                            &prepared,
                            m.rt.settings.as_mut(),
                        )
                    }),
                    Err(error) => Err(
                        riff_backend::app::library_paths::LibraryPathActionError::MarkerWrite(
                            error.to_string(),
                        ),
                    ),
                }
            }
            Err(error) => Err(error),
        }
    } else {
        model.with(|m| {
            let mut library = m.rt.library.lock_or_recover();
            library.library_paths.set_marker_opt_in(
                &path,
                false,
                m.rt.volume_observer.as_ref(),
                m.rt.settings.as_mut(),
            )
        })
    };
    match result {
        Ok(()) => state.settings_status.set(Some(if enabled {
            tr(SettingsKey::LibraryMarkerEnabled)
        } else {
            tr(SettingsKey::LibraryMarkerDisabled)
        })),
        Err(error) => state
            .settings_status
            .set(Some(library_path_action_error(&error))),
    }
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
            text(tr(SettingsKey::LibraryNoMountedVolumes))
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
                    text(tr_args(
                        SettingsKey::LibraryLocateHeading,
                        &[("label", entry.label.clone())],
                    ))
                    .flex_1()
                    .role_body()
                    .text_color(move || palette.get().ink),
                )
                .child(action_row(
                    state,
                    "library-locate-cancel",
                    ShellKey::SidebarCancel,
                    move || {
                        state.library_locate_row.set(None);
                        state.library_locate_candidates.set(Arc::from([]));
                    },
                )),
        )
        .child(
            text(tr(SettingsKey::LibraryLocateHelp))
                .role_label()
                .text_color(move || palette.get().ink_3),
        )
        .children(options)
        .into_element()
}

/// The concurrent-work gate for the open relocation preview, asked of the
/// relocation service itself so the UI and the worker read the same gate
/// without holding the Library Session lock.
fn relocation_block_reason(model: Stored<UiModel>, draft: &RelocationDraft) -> Option<String> {
    model.with(|m| m.rt.relocations.block_reason(draft))
}

/// The primary Confirm action of the relocation preview: dimmed and inert
/// while collisions or concurrent work block it.
fn relocation_confirm_button(
    state: UiState,
    disabled: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let palette = state.palette;
    riff_gui_theme::ring::tab_ring(
        view()
            .on_press(on_press)
            .test_id("library-relocation-confirm")
            .label(tr(SettingsKey::LibraryConfirmRelocation))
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
            .child(
                text(tr(SettingsKey::LibraryConfirmRelocation))
                    .role_body()
                    .text_color(move || {
                        if disabled {
                            palette.get().ink_3
                        } else {
                            palette.get().on_brand
                        }
                    }),
            ),
        palette,
    )
}

/// The old and new roots, observed volume identity and candidate path
/// identity policy in the relocation preview band.
fn relocation_identity_rows(
    draft_view: &RelocationDraftView,
    palette: Signal<Palette>,
) -> impl IntoElement {
    let request = &draft_view.draft.request;
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .child(
            text(tr_args(
                SettingsKey::LibraryOldRoot,
                &[("path", request.old_root.display().to_string())],
            ))
            .role_label()
            .text_color(move || palette.get().ink_2)
            .test_id("library-relocation-old-root"),
        )
        .child(
            text(tr_args(
                SettingsKey::LibraryNewRoot,
                &[("path", request.new_root.display().to_string())],
            ))
            .role_label()
            .text_color(move || palette.get().ink_2)
            .test_id("library-relocation-new-root"),
        )
        .child(
            text(tr_args(
                SettingsKey::LibraryVolumeIdentity,
                &[("identity", draft_view.draft.candidate_identity.clone())],
            ))
            .role_label()
            .text_color(move || palette.get().ink_2)
            .test_id("library-relocation-identity"),
        )
        .child(
            text(tr_args(
                SettingsKey::LibraryPathPolicy,
                &[("policy", draft_view.policy.clone())],
            ))
            .role_label()
            .text_color(move || palette.get().ink_3)
            .test_id("library-relocation-policy"),
        )
}

/// The disabled-reason and failed-confirmation rows of the relocation preview
/// band, stacked above its actions.
fn relocation_alerts(
    draft_view: &RelocationDraftView,
    disabled_reason: Option<String>,
    palette: Signal<Palette>,
) -> AnyElement {
    let mut alerts = view().flex_col();
    if let Some(reason) = disabled_reason {
        alerts = alerts.child(
            text(tr_args(
                SettingsKey::LibraryConfirmDisabled,
                &[("reason", reason)],
            ))
            .role_label()
            .text_color(move || palette.get().error)
            .test_id("library-relocation-blocked"),
        );
    }
    if let Some(error) = &draft_view.error {
        alerts = alerts.child(
            text(tr_args(
                SettingsKey::LibraryRelocationFailed,
                &[("error", error.clone())],
            ))
            .role_label()
            .text_color(move || palette.get().error)
            .test_id("library-relocation-error"),
        );
    }
    alerts.into_element()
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
    let label = draft_view.label.clone();
    let pending = state.library_relocation_pending.get().is_some();
    let disabled = !draft_view.is_confirmable() || blocked.is_some() || pending;
    let disabled_reason = if pending {
        Some(tr(SettingsKey::LibraryRelocationInProgress))
    } else {
        blocked.or_else(|| {
            (!draft_view.is_confirmable()).then(|| tr(SettingsKey::LibraryResolveCollisions))
        })
    };

    view()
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
                    text(tr_args(
                        SettingsKey::LibraryRelocationPreview,
                        &[("label", label)],
                    ))
                    .flex_1()
                    .role_body()
                    .text_color(move || palette.get().ink),
                )
                .child(action_row(
                    state,
                    "library-relocation-cancel",
                    ShellKey::SidebarCancel,
                    move || cancel_relocation_action(model, state),
                )),
        )
        .child(relocation_identity_rows(draft_view, palette))
        .child(relocation_counts(draft_view))
        .child(relocation_collisions(draft_view, palette))
        .child(relocation_alerts(draft_view, disabled_reason, palette))
        .child(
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
        tr_args(
            SettingsKey::LibraryRelocationCountTracks,
            &[("count", preview.track_count.to_string())],
        ),
        tr_args(
            SettingsKey::LibraryRelocationCountPlaylistEntries,
            &[("count", preview.playlist_entry_count.to_string())],
        ),
        tr_args(
            SettingsKey::LibraryRelocationCountFingerprints,
            &[("count", preview.fingerprint_count.to_string())],
        ),
        tr_args(
            SettingsKey::LibraryRelocationCountFidelity,
            &[("count", preview.fidelity_count.to_string())],
        ),
        tr_args(
            SettingsKey::LibraryRelocationCountDuplicateEdges,
            &[("count", preview.duplicate_edge_count.to_string())],
        ),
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
            text(tr_args(
                SettingsKey::LibraryRelocationCollisions,
                &[("count", draft_view.collisions.len().to_string())],
            ))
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

/// Submit the relocation preview request for Library Path `id` at the
/// observed candidate root to the background relocation worker. The pump
/// polls the settled outcome: a ready preview opens the band, a failure
/// clears the pinned selection and reports the reason through the status
/// line.
fn open_relocation_preview(model: Stored<UiModel>, state: UiState, id: &str, candidate: PathBuf) {
    model.with(|m| {
        m.rt.relocations.request_preview(RelocationPreviewRequest {
            library_path_id: id.to_owned(),
            candidate,
        });
    });
    state.library_relocation.set(None);
    state
        .library_relocation_pending
        .set(Some(RelocationPending::Preview {
            library_path_id: id.to_owned(),
        }));
    state.library_locate_row.set(None);
    state.library_locate_candidates.set(Arc::from([]));
}

/// Submit the open relocation preview's confirmation to the background
/// worker. Success closes the band and reports the new mount in the page
/// status; a refusal keeps the preview open with the error visible.
fn confirm_relocation_action(model: Stored<UiModel>, state: UiState) {
    let Some(draft_view) = state.library_relocation.get() else {
        return;
    };
    if state.library_relocation_pending.get_untracked().is_some() {
        return;
    }
    model.with(|m| {
        m.rt.relocations.request_confirm(draft_view.draft.clone());
    });
    state
        .library_relocation_pending
        .set(Some(RelocationPending::Confirm));
}

/// Cancel the open relocation preview: drop the session's pinned candidate
/// and close the band, leaving the Store and records untouched. A
/// confirmation already handed to the worker is not cancelled (the Store
/// transaction may be committing).
fn cancel_relocation_action(model: Stored<UiModel>, state: UiState) {
    if matches!(
        state.library_relocation_pending.get_untracked(),
        Some(RelocationPending::Confirm)
    ) {
        return;
    }
    let Some(draft_view) = state.library_relocation.get() else {
        return;
    };
    let id = draft_view.draft.library_path_id.clone();
    model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library
            .library_paths
            .clear_relocation_candidate(&id, m.rt.settings.as_mut());
    });
    state.library_relocation.set(None);
    state.library_relocation_pending.set(None);
    state.library_locate_row.set(None);
    state.library_locate_candidates.set(Arc::from([]));
    state
        .settings_status
        .set(Some(tr(SettingsKey::LibraryRelocationCanceled)));
}

/// The fallback display name for a volume that reports no label.
fn volume_label(kind: VolumeKind) -> SettingsKey {
    match kind {
        VolumeKind::Local => SettingsKey::LibraryVolumeLocal,
        VolumeKind::Removable => SettingsKey::LibraryVolumeRemovable,
        VolumeKind::Network => SettingsKey::LibraryVolumeNetwork,
        VolumeKind::Optical => SettingsKey::LibraryVolumeOptical,
        VolumeKind::Unknown => SettingsKey::LibraryVolumeUnknown,
    }
}

/// The Cancel scans row: visible only while at least one registered root is
/// scanning, and cancels every running root. Committed scan batches stay.
fn cancel_scans_row(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    setting_row(
        state,
        "library-cancel-scans-row",
        SettingsKey::LibraryCancelScans,
        SettingsKey::LibraryCancelScansDetail,
        action_row(
            state,
            "library-cancel-scans",
            SettingsKey::LibraryCancelScansAction,
            move || {
                model.with(|m| m.rt.scans.cancel());
            },
        ),
    )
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
            text(tr(SettingsKey::LibraryLastScan))
                .flex_1()
                .role_body()
                .text_color(move || palette.get().ink),
        )
        .child(dynamic(move || {
            text(riff_gui_model::relative_age(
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
            text(tr(SettingsKey::LibraryClearConfirm))
                .flex_1()
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
        .child(danger_row(
            state,
            "library-clear-confirm",
            SettingsKey::LibraryClearLibraryAction,
            move || clear_library(model, state),
        ))
        .child(action_row(
            state,
            "library-clear-cancel",
            ShellKey::SidebarCancel,
            move || state.clear_confirm.set(false),
        ))
        .into_element()
}

/// Add the typed path: the empty draft is this field's own refusal, and
/// everything else — the existence check, the canonical form, the dedupe and
/// the report — is the one acceptance rule the picker and the drop handler
/// share. The platform adapter owns that rule, so the surface asks for it by
/// path through the bridge's platform-effect registry; the adapter clears the
/// draft when it accepts, so a refusal keeps the text for correction.
fn add_path(model: Stored<UiModel>, state: UiState) {
    let text = state.library_add_draft.get().trim().to_owned();
    if text.is_empty() {
        state
            .settings_status
            .set(Some(tr(SettingsKey::LibraryEnterFolderPath)));
        return;
    }
    riff_gui_bridge::intent::apply_platform(
        model,
        state,
        &PlatformIntent::AddLibraryPath(std::path::PathBuf::from(&text)),
    );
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
        state.settings_status.set(Some(tr_args(
            SettingsKey::LibraryForgotStatus,
            &[("label", entry.label.clone())],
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
    state.settings_status.set(Some(tr_args(
        SettingsKey::LibraryRemovedStatus,
        &[("label", entry.label.clone())],
    )));
    clear_row_transients(state, &entry.id);
}

/// Close the page-local Diagnostics block, Locate chooser, and relocation
/// preview when they belonged to the row that just left the active list.
fn clear_row_transients(state: UiState, id: &str) {
    if state.library_diagnostics.get_untracked().as_deref() == Some(id) {
        state.library_diagnostics.set(None);
        state.library_diagnostics_technical.set(false);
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
    if matches!(
        state.library_relocation_pending.get_untracked(),
        Some(RelocationPending::Preview { library_path_id }) if library_path_id == id
    ) {
        state.library_relocation_pending.set(None);
    }
}

fn toggle_diagnostics(state: UiState, entry: &LibraryPathView) {
    if state.library_diagnostics.get_untracked().as_deref() == Some(entry.id.as_str()) {
        state.library_diagnostics.set(None);
    } else {
        if entry.kind == LibraryPathKind::Network {
            state
                .library_network_identity_draft
                .set(entry.identity_value.clone().unwrap_or_default());
        }
        state.library_diagnostics.set(Some(entry.id.clone()));
    }
    state.library_diagnostics_technical.set(false);
}

fn open_locate(model: Stored<UiModel>, state: UiState, entry: &LibraryPathView) {
    state.library_relocation.set(None);
    if matches!(
        state.library_relocation_pending.get_untracked(),
        Some(RelocationPending::Preview { .. })
    ) {
        state.library_relocation_pending.set(None);
    }
    if let Some(Availability::RelocationPending { candidate_path, .. }) = &entry.availability {
        open_relocation_preview(model, state, &entry.id, candidate_path.clone());
        return;
    }
    let candidates: Arc<[LocateCandidateView]> = model.with(|m| {
        let observed = {
            let library = m.rt.library.lock_or_recover();
            library.library_paths.snapshot().volumes.clone()
        };
        observed
            .into_iter()
            .map(|volume| {
                let source = tr(LibraryPathView::identity_source_label(
                    volume.identity.source,
                ));
                let value = volume.identity.value;
                let label = volume
                    .label
                    .filter(|label| !label.trim().is_empty())
                    .unwrap_or_else(|| tr(volume_label(volume.kind)));
                let line = tr_args(
                    SettingsKey::LibraryLocateCandidateLine,
                    &[
                        ("label", label.clone()),
                        ("path", volume.mount_path.display().to_string()),
                        ("value", value.clone()),
                        ("source", source.clone()),
                    ],
                );
                LocateCandidateView {
                    path: volume.mount_path,
                    label,
                    identity: format!("{source} \u{b7} {value}"),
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
        LocateOutcome::Reapplied => tr_args(
            SettingsKey::LibraryLocatedStatus,
            &[("label", label), ("path", candidate.display().to_string())],
        ),
        LocateOutcome::Reenabled { root } => tr_args(
            SettingsKey::LibraryReenabledStatus,
            &[("label", label), ("path", root.display().to_string())],
        ),
        LocateOutcome::RelocationPending { candidate } => {
            state.library_locate_row.set(None);
            state.library_locate_candidates.set(Arc::from([]));
            open_relocation_preview(model, state, &id, candidate);
            return;
        }
        LocateOutcome::NoMatch => tr_args(
            SettingsKey::LibraryIdentityMismatchStatus,
            &[("path", candidate.display().to_string()), ("label", label)],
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
            state.settings_status.set(Some(tr_args(
                SettingsKey::LibraryClearedStatus,
                &[("tracks", riff_gui_model::track_word(removed))],
            )));
        }
        Err(e) => state.settings_status.set(Some(error_text(&e.to_detail()))),
    }
    state.clear_confirm.set(false);
}

/// Render a Library Path configuration failure through the keyed error
/// sentence, preserving any opaque detail.
fn library_path_action_error(error: &LibraryPathActionError) -> String {
    match error {
        LibraryPathActionError::Store(error) => error_text(&error.to_detail()),
        LibraryPathActionError::NotActive => tr(SettingsKey::LibraryErrorPathNotActive),
        LibraryPathActionError::NotNetwork => tr(SettingsKey::LibraryErrorNotNetwork),
        LibraryPathActionError::NotRemovable => tr(SettingsKey::LibraryErrorNotRemovable),
        LibraryPathActionError::NoStableIdentity => tr(SettingsKey::LibraryErrorNoStableIdentity),
        LibraryPathActionError::IdentityMismatch => tr(SettingsKey::LibraryErrorIdentityMismatch),
        LibraryPathActionError::NotMounted => tr(SettingsKey::LibraryErrorNotMounted),
        LibraryPathActionError::MarkerWrite(reason) => error_text(&DetailMessage::new(
            SettingsKey::LibraryErrorMarkerWrite,
            reason.clone(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn relative_time_reads_in_the_pages_unit_steps() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let at = |secs| Some(now - Duration::from_secs(secs));
        assert_eq!(
            riff_gui_model::relative_age_in("en", at(59), now),
            "just now"
        );
        assert_eq!(
            riff_gui_model::relative_age_in("en", at(60), now),
            "1 minute ago"
        );
        assert_eq!(
            riff_gui_model::relative_age_in("en", at(120), now),
            "2 minutes ago"
        );
        assert_eq!(
            riff_gui_model::relative_age_in("en", at(3_600), now),
            "1 hour ago"
        );
        assert_eq!(
            riff_gui_model::relative_age_in("en", at(90_000), now),
            "1 day ago"
        );
        assert_eq!(
            riff_gui_model::relative_age_in("en", at(200_000), now),
            "2 days ago"
        );
        assert_eq!(
            riff_gui_model::relative_age_in("en", Some(now + Duration::from_secs(5)), now),
            "just now",
            "a clock-skewed future stamp never reads as negative"
        );
        assert_eq!(riff_gui_model::relative_age_in("en", None, now), "Never");
    }
}
