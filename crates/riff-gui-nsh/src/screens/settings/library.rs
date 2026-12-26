//! The Library page: the registered paths with their readiness and watch
//! states, the add path field, rescan, remove, Clear Library, and the
//! Duplicate detection card (library-wide coverage and the manual
//! Fingerprint Pass control).

use nsh_base::input;
use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::fingerprint_service::FingerprintCommand;
use riff_backend::app::library_paths::{Availability, LibraryPaths};
use std::borrow::Cow;
use std::time::SystemTime;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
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

/// One row per registered path: path and readiness on the left, the watch
/// switch and the two actions on the right.
fn path_rows(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let rows = state.library_paths.get();
    if rows.is_empty() {
        return view()
            .py(px(tokens::SPACE_SM))
            .child(
                text("No folders registered yet.")
                    .role_label()
                    .text_color(move || palette.get().ink_3)
                    .test_id("library-paths-empty"),
            )
            .into_element();
    }
    view()
        .flex_col()
        .test_id("library-paths")
        .children(rows.iter().enumerate().map(|(index, row)| {
            let path = row.path.clone();
            let readiness = row.readiness.clone();
            let warning = row.watch_warning.clone();
            let watching = row.watching;
            let watch_path = path.clone();
            let rescan_path = path.clone();
            let clear_path = path.clone();
            let remove_path = path.clone();
            let mut element = view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_MD))
                .py(px(tokens::SPACE_SM))
                .test_id("library-path");
            if index > 0 {
                element = element
                    .border_t(px(tokens::BORDER_HAIRLINE))
                    .border_color(move || palette.get().line);
            }
            element
                .child(
                    view()
                        .flex_1()
                        .flex_col()
                        .gap(px(tokens::SPACE_XS))
                        .child(
                            text(move || crate::model::display_path(&path))
                                .role_body()
                                .truncate()
                                .text_color(move || palette.get().ink),
                        )
                        .child(
                            text(move || match &warning {
                                Some(reason) => {
                                    format!("{readiness} \u{b7} watch failed: {reason}")
                                }
                                None => readiness.clone(),
                            })
                            .role_label()
                            .text_color(move || palette.get().ink_3),
                        ),
                )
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
                ))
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
                .child(action_row(state, "library-remove", "Remove", move || {
                    remove_path_row(model, remove_path.clone());
                }))
                .into_element()
        }))
        .into_element()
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
    let Some(then) = then else {
        return "Never".to_owned();
    };
    let age = now.duration_since(then).map_or(0, |age| age.as_secs());
    match age {
        0..60 => "just now".to_owned(),
        60..3_600 => ago(age / 60, "minute"),
        3_600..86_400 => ago(age / 3_600, "hour"),
        _ => ago(age / 86_400, "day"),
    }
}

fn ago(count: u64, unit: &str) -> String {
    if count == 1 {
        format!("1 {unit} ago")
    } else {
        format!("{count} {unit}s ago")
    }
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

fn remove_path_row(model: Stored<UiModel>, path: std::path::PathBuf) {
    model.with(|m| {
        let mut library = m.rt.library.lock_or_recover();
        library.library_paths.retire(
            &path,
            m.rt.settings.as_mut(),
            m.rt.library_mutations.as_mut(),
        );
    });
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
