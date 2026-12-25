//! The Advanced page: progressive disclosure, notifications, close-to-quit,
//! the thumbnail cache, and the library-wide `ReplayGain` pass.

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::fidelity_pass::FidelityCommand;
use riff_backend::app::replaygain_pass::PassCommand;
use riff_backend::app::store::FidelityCoverage;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

use super::{action_row, section, setting_row, status_line, toggle_row};

/// The page.
pub fn page(model: Stored<UiModel>, state: UiState) -> AnyElement {
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XXL))
        .test_id("settings-advanced")
        .child(interface_card(model, state))
        .child(cache_card(model, state))
        .child(pass_card(model, state))
        .child(fidelity_pass_card(model, state))
        .child(status_line(
            state.palette,
            state.settings_status.get(),
            "settings-status",
        ))
        .into_element()
}

/// The interface flags: advanced mode, OS notifications, quit on close.
fn interface_card(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let flags = move || {
        let _ = state.settings.get();
        model.with(|m| m.rt.library.lock_or_recover().ui_flags.clone())
    };
    section(
        state,
        "settings-advanced-interface",
        "Interface",
        [
            toggle_row(
                state,
                "settings-advanced-mode",
                "Advanced mode",
                "Show the power features, including Never Played and Lost Gems.",
                move || flags().advanced_mode,
                move |on| {
                    model.with(|m| {
                        m.rt.library.lock_or_recover().ui_flags.advanced_mode = on;
                    });
                },
            )
            .into_element(),
            toggle_row(
                state,
                "settings-notifications",
                "System notifications",
                "Raise an OS notification when a scan you start finishes or playback fails.",
                move || flags().system_notifications,
                move |on| {
                    model.with(|m| {
                        m.rt.library.lock_or_recover().ui_flags.system_notifications = on;
                    });
                },
            )
            .into_element(),
            toggle_row(
                state,
                "settings-close-quits",
                "Quit on close",
                "Closing the window quits riff instead of hiding it.",
                move || flags().close_quits_app,
                move |on| {
                    model.with(|m| {
                        m.rt.library.lock_or_recover().ui_flags.close_quits_app = on;
                    });
                },
            )
            .into_element(),
        ],
    )
    .into_element()
}

/// The thumbnail cache's only reclaim.
fn cache_card(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    section(
        state,
        "settings-advanced-cache",
        "Thumbnail cache",
        [
            setting_row(
                state,
                "settings-clear-thumbnails-row",
                "Cached cover thumbnails",
                "Encoded covers kept on disk for faster startup. Clearing them is safe.",
                action_row(
                    state,
                    "settings-clear-thumbnails",
                    "Clear cache",
                    move || model.with(|m| m.rt.covers.clear_cache()),
                ),
            )
            .into_element(),
            dynamic(move || {
                let Some(status) = state.cache_status.get() else {
                    return view().into_element();
                };
                view()
                    .pb(px(tokens::SPACE_SM))
                    .child(status_line(palette, Some(status), "settings-cache-status"))
                    .into_element()
            })
            .into_element(),
        ],
    )
    .into_element()
}

/// The library-wide `ReplayGain` pass: what to write, and its run controls.
#[allow(clippy::too_many_lines)]
fn pass_card(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let pass_prefs = move || {
        let _ = state.settings.get();
        model.with(|m| m.rt.library.lock_or_recover().pass_prefs)
    };
    let progress = move || {
        let (done, total) = state.pass_progress.get();
        if total == 0 {
            String::new()
        } else {
            format!("{done}/{total}")
        }
    };
    let running = move || {
        let _ = state.pass_progress.get();
        model.with(|m| m.rt.passes.is_running())
    };
    section(
        state,
        "settings-advanced-pass",
        "ReplayGain pass",
        [
            view()
                .py(px(tokens::SPACE_SM))
                .child(
                    text("Measure the whole library and write the values you pick.")
                        .role_label()
                        .text_color(move || palette.get().ink_3),
                )
                .into_element(),
            toggle_row(
                state,
                "settings-pass-track",
                "Track values",
                "Write each track's own measured pair.",
                move || pass_prefs().track_values,
                move |on| {
                    model.with(|m| {
                        m.rt.library.lock_or_recover().pass_prefs.track_values = on;
                    });
                },
            )
            .into_element(),
            toggle_row(
                state,
                "settings-pass-album",
                "Album values",
                "Write each album's aggregate to its tracks.",
                move || pass_prefs().album_values,
                move |on| {
                    model.with(|m| {
                        m.rt.library.lock_or_recover().pass_prefs.album_values = on;
                    });
                },
            )
            .into_element(),
            toggle_row(
                state,
                "settings-pass-force",
                "Re-measure already measured tracks",
                "Ignore the stored values and measure everything again.",
                move || state.pass_force.get(),
                move |on| state.pass_force.set(on),
            )
            .into_element(),
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_MD))
                .py(px(tokens::SPACE_SM))
                .child(action_row(
                    state,
                    "settings-pass-start",
                    "Start pass",
                    move || start_pass(model, state),
                ))
                .child(action_row(
                    state,
                    "settings-pass-cancel",
                    "Cancel pass",
                    move || model.with(|m| m.rt.passes.cancel()),
                ))
                .child(
                    text(progress)
                        .role_label()
                        .text_color(move || palette.get().ink_3)
                        .test_id("settings-pass-progress"),
                )
                .children(running().then(|| {
                    text("Running")
                        .role_label()
                        .text_color(move || palette.get().brand_ink)
                }))
                .into_element(),
            dynamic(move || {
                let Some(status) = state.pass_status.get() else {
                    return view().into_element();
                };
                view()
                    .pb(px(tokens::SPACE_SM))
                    .child(status_line(palette, Some(status), "settings-pass-status"))
                    .into_element()
            })
            .into_element(),
        ],
    )
    .into_element()
}

/// The library-wide Fidelity Pass: what it measures, how much of the Library
/// is measured, and its run controls.
#[allow(clippy::too_many_lines)]
fn fidelity_pass_card(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let palette = state.palette;
    let coverage = move || {
        let _ = state.fidelity_revision.get();
        let _ = state.library_revision.get();
        model.with(|m| m.rt.session_views.fidelity_coverage())
    };
    let fidelity_prefs = move || {
        let _ = state.settings.get();
        model.with(|m| m.rt.library.lock_or_recover().fidelity_prefs)
    };
    let progress = move || {
        let (done, total) = state.fidelity_progress.get();
        if total == 0 {
            String::new()
        } else {
            format!("{done}/{total}")
        }
    };
    let running = move || {
        let _ = state.fidelity_progress.get();
        model.with(|m| m.rt.fidelity.is_running())
    };
    section(
        state,
        "settings-advanced-fidelity",
        "Fidelity pass",
        [
            view()
                .py(px(tokens::SPACE_SM))
                .child(
                    text(
                        "Measure the library's audio and record what it contains. \
                         Never changes your files.",
                    )
                    .role_label()
                    .text_color(move || palette.get().ink_3),
                )
                .into_element(),
            dynamic(move || {
                let line = fidelity_coverage_line(&coverage());
                text(line)
                    .role_label()
                    .text_color(move || palette.get().ink_3)
                    .test_id("settings-fidelity-coverage")
                    .into_element()
            })
            .into_element(),
            toggle_row(
                state,
                "settings-fidelity-after-scan",
                "Analyze after every scan",
                "Start a library-wide pass after a completed scan.",
                move || fidelity_prefs().analyze_after_scan,
                move |on| {
                    model.with(|m| {
                        m.rt.library
                            .lock_or_recover()
                            .fidelity_prefs
                            .analyze_after_scan = on;
                    });
                },
            )
            .into_element(),
            toggle_row(
                state,
                "settings-fidelity-force",
                "Re-analyze analyzed tracks",
                "Ignore stored passports and analyze everything again.",
                move || state.fidelity_force.get(),
                move |on| state.fidelity_force.set(on),
            )
            .into_element(),
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_MD))
                .py(px(tokens::SPACE_SM))
                .child(action_row(
                    state,
                    "settings-fidelity-start",
                    "Start pass",
                    move || {
                        let force = state.fidelity_force.get();
                        model.with(|m| {
                            m.rt.fidelity.submit(FidelityCommand::LibraryWide { force });
                        });
                    },
                ))
                .child(action_row(
                    state,
                    "settings-fidelity-cancel",
                    "Cancel pass",
                    move || model.with(|m| m.rt.fidelity.cancel()),
                ))
                .child(
                    text(progress)
                        .role_label()
                        .text_color(move || palette.get().ink_3)
                        .test_id("settings-fidelity-progress"),
                )
                .children(running().then(|| {
                    text("Running")
                        .role_label()
                        .text_color(move || palette.get().brand_ink)
                }))
                .into_element(),
            dynamic(move || {
                let Some(status) = state.fidelity_status.get() else {
                    return view().into_element();
                };
                view()
                    .pb(px(tokens::SPACE_SM))
                    .child(status_line(
                        palette,
                        Some(status),
                        "settings-fidelity-status",
                    ))
                    .into_element()
            })
            .into_element(),
        ],
    )
    .into_element()
}

/// The Fidelity coverage line: `No tracks in the library` when empty,
/// otherwise analyzed (`ready + silent`) of total with failed and flagged
/// counts beside it. A failed Track counts in both numbers: its analysis
/// failed and the pass flagged it.
fn fidelity_coverage_line(coverage: &FidelityCoverage) -> String {
    if coverage.total == 0 {
        return "No tracks in the library".to_owned();
    }
    format!(
        "{} of {} tracks analyzed \u{b7} {} failed \u{b7} {} flagged",
        format_count(coverage.ready + coverage.silent),
        format_count(coverage.total),
        format_count(coverage.failed),
        format_count(coverage.flagged)
    )
}

/// Group a count's digits in thousands with commas. The Flagged review's
/// coverage line shares it, so the four totals read like the Settings
/// card's.
pub(crate) fn format_count(value: usize) -> String {
    let digits = value.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (len - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn start_pass(model: Stored<UiModel>, state: UiState) {
    let prefs = model.with(|m| m.rt.library.lock_or_recover().pass_prefs);
    if !prefs.track_values && !prefs.album_values {
        state
            .settings_status
            .set(Some("Pick Track values, Album values, or both".to_owned()));
        return;
    }
    model.with(|m| {
        m.rt.passes.submit(PassCommand::LibraryWide {
            track_values: prefs.track_values,
            album_values: prefs.album_values,
            force: state.pass_force.get(),
        });
    });
}
