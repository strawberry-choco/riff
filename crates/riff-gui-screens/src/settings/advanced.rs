//! The Advanced page: progressive disclosure, notifications, close-to-quit,
//! the thumbnail cache, the library-wide `ReplayGain` pass, and the Fidelity
//! pass settings. The Flagged Tracks tab owns the Fidelity pass run controls.

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::replaygain_pass::PassCommand;
use riff_backend::composition::deep_fidelity_available;
use riff_backend::domain::messages::{LibraryKey, SettingsKey};

use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;
use riff_gui_model::i18n::tr;
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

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
        .child(fidelity_settings_card(model, state))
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
        SettingsKey::AdvancedInterface,
        [
            toggle_row(
                state,
                "settings-advanced-mode",
                SettingsKey::AdvancedMode,
                SettingsKey::AdvancedModeDetail,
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
                SettingsKey::AdvancedNotifications,
                SettingsKey::AdvancedNotificationsDetail,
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
                SettingsKey::AdvancedQuitOnClose,
                SettingsKey::AdvancedQuitOnCloseDetail,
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
        SettingsKey::AdvancedCache,
        [
            setting_row(
                state,
                "settings-clear-thumbnails-row",
                SettingsKey::AdvancedCacheRow,
                SettingsKey::AdvancedCacheDetail,
                action_row(
                    state,
                    "settings-clear-thumbnails",
                    SettingsKey::AdvancedClearCache,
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
        SettingsKey::AdvancedPass,
        [
            view()
                .py(px(tokens::SPACE_SM))
                .child(
                    text(tr(SettingsKey::AdvancedPassBlurb))
                        .role_label()
                        .text_color(move || palette.get().ink_3),
                )
                .into_element(),
            toggle_row(
                state,
                "settings-pass-track",
                SettingsKey::AdvancedPassTrackValues,
                SettingsKey::AdvancedPassTrackValuesDetail,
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
                SettingsKey::AdvancedPassAlbumValues,
                SettingsKey::AdvancedPassAlbumValuesDetail,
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
                SettingsKey::AdvancedPassForce,
                SettingsKey::AdvancedPassForceDetail,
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
                    LibraryKey::StartPass,
                    move || start_pass(model, state),
                ))
                .child(action_row(
                    state,
                    "settings-pass-cancel",
                    LibraryKey::CancelPass,
                    move || model.with(|m| m.rt.passes.cancel()),
                ))
                .child(
                    text(progress)
                        .role_label()
                        .text_color(move || palette.get().ink_3)
                        .test_id("settings-pass-progress"),
                )
                .children(running().then(|| {
                    text(tr(LibraryKey::Running))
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

/// The Fidelity pass settings: whether a completed scan starts a pass,
/// whether a library-wide pass continues into deep lossless verification
/// (only in a build that compiled choon in), and whether the next pass
/// ignores stored passports. The start, cancel and progress controls live
/// beside the Flagged Tracks list the pass fills.
fn fidelity_settings_card(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let fidelity_prefs = move || {
        let _ = state.settings.get();
        model.with(|m| m.rt.library.lock_or_recover().fidelity_prefs)
    };
    let after_scan = toggle_row(
        state,
        "settings-fidelity-after-scan",
        SettingsKey::AdvancedFidelityAfterScan,
        SettingsKey::AdvancedFidelityAfterScanDetail,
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
    .into_element();
    let force = toggle_row(
        state,
        "settings-fidelity-force",
        SettingsKey::AdvancedFidelityForce,
        SettingsKey::AdvancedFidelityForceDetail,
        move || state.fidelity_force.get(),
        move |on| state.fidelity_force.set(on),
    )
    .into_element();
    // The deep lossless verification toggle exists only in a build that
    // compiled choon in; a build without the feature omits it and never runs
    // the deep phase.
    let deep = deep_fidelity_available().then(|| {
        toggle_row(
            state,
            "settings-fidelity-deep-verify",
            SettingsKey::AdvancedFidelityDeepVerify,
            SettingsKey::AdvancedFidelityDeepVerifyDetail,
            move || fidelity_prefs().deep_verify,
            move |on| {
                model.with(|m| {
                    m.rt.library.lock_or_recover().fidelity_prefs.deep_verify = on;
                });
            },
        )
        .into_element()
    });
    section(
        state,
        "settings-advanced-fidelity",
        SettingsKey::AdvancedFidelity,
        [after_scan].into_iter().chain(deep).chain([force]),
    )
    .into_element()
}

fn start_pass(model: Stored<UiModel>, state: UiState) {
    let prefs = model.with(|m| m.rt.library.lock_or_recover().pass_prefs);
    if !prefs.track_values && !prefs.album_values {
        state
            .settings_status
            .set(Some(tr(SettingsKey::AdvancedPassPickValues)));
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
