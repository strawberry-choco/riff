//! The Advanced page: progressive disclosure, notifications, close-to-quit,
//! the thumbnail cache, and the library-wide `ReplayGain` pass.

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::replaygain_pass::PassCommand;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::theme::tokens;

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
        .child(status_line(state))
        .into_element()
}

/// The interface flags: advanced mode, OS notifications, quit on close.
fn interface_card(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let flags = move || {
        let _ = state.settings.get();
        model.with(|m| m.rt.library.lock_or_recover().ui_flags)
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
                "Raise an OS notification when background work finishes.",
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
                    .child(
                        text(move || status.clone())
                            .text_xs()
                            .text_color(move || palette.get().ink_2)
                            .test_id("settings-cache-status"),
                    )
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
                        .text_xs()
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
                        .text_xs()
                        .text_color(move || palette.get().ink_3)
                        .test_id("settings-pass-progress"),
                )
                .children(running().then(|| {
                    text("Running")
                        .text_xs()
                        .text_color(move || palette.get().brand_primary)
                }))
                .into_element(),
            dynamic(move || {
                let Some(status) = state.pass_status.get() else {
                    return view().into_element();
                };
                view()
                    .pb(px(tokens::SPACE_SM))
                    .child(
                        text(move || status.clone())
                            .text_xs()
                            .text_color(move || palette.get().ink_2)
                            .test_id("settings-pass-status"),
                    )
                    .into_element()
            })
            .into_element(),
        ],
    )
    .into_element()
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
