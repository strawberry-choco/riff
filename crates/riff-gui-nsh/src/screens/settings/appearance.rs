//! The Appearance page: dark, light, system, the two high-contrast
//! variants, and Reduce Motion. Every choice writes the palette signal, so
//! the whole shell repaints without a restart.

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::domain::messages::SettingsKey;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::i18n::tr;
use crate::model::{
    APPEARANCE_MODES, AppearanceMode, appearance_id, appearance_label, appearance_palette,
};
use riff_gui_nsh_theme::motion::MotionWash;
use riff_gui_nsh_theme::ring::tab_ring;
use riff_gui_nsh_theme::tokens;
use riff_gui_nsh_theme::type_roles::TypeRole;

use super::{section, toggle_row};

/// The page.
pub fn page(model: Stored<UiModel>, state: UiState) -> AnyElement {
    let reduce_motion = move || {
        let _ = state.settings.get();
        model.with(|m| m.rt.library.lock_or_recover().ui_flags.reduce_motion)
    };
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XXL))
        .test_id("settings-appearance")
        .child(section(
            state,
            "settings-appearance-theme",
            SettingsKey::AppearanceTheme,
            APPEARANCE_MODES
                .iter()
                .map(|mode| theme_row(model, state, *mode)),
        ))
        .child(section(
            state,
            "settings-appearance-motion",
            SettingsKey::AppearanceMotion,
            [toggle_row(
                state,
                "settings-reduce-motion",
                SettingsKey::AppearanceReduceMotion,
                SettingsKey::AppearanceReduceMotionDetail,
                reduce_motion,
                move |on| {
                    model.with(|m| {
                        m.rt.library.lock_or_recover().ui_flags.reduce_motion = on;
                    });
                    riff_gui_nsh_theme::motion::set_reduce_motion(on);
                },
            )
            .into_element()],
        ))
        .into_element()
}

/// One theme choice: a radio, the mode's name, and the selected ring.
fn theme_row(model: Stored<UiModel>, state: UiState, mode: AppearanceMode) -> AnyElement {
    let palette = state.palette;
    let selected = move || state.appearance.get() == mode;
    tab_ring(
        view()
            .on_press(move || choose(model, state, mode))
            .test_id(&format!("settings-appearance-{}", appearance_id(mode)))
            .label(tr(appearance_label(mode)))
            .accessibility_state(move || AccessibilityState {
                selected: selected(),
                ..AccessibilityState::default()
            })
            .flex_row()
            .items_center()
            .gap(px(tokens::SPACE_MD))
            .py(px(tokens::SPACE_MD))
            .rounded(px(tokens::RADIUS_XS))
            .hover_wash()
            .hover(|s| s.bg(move || palette.get().row_hover))
            .child(
                view()
                    .flex_shrink(0.0)
                    .items_center()
                    .justify_center()
                    .w(px(tokens::RADIO_D))
                    .h(px(tokens::RADIO_D))
                    .rounded(px(tokens::RADIUS_FULL))
                    .border(px(tokens::BORDER_HAIRLINE))
                    .border_color(move || {
                        if selected() {
                            palette.get().brand_ink
                        } else {
                            palette.get().border
                        }
                    })
                    .transition_default()
                    .child(
                        view()
                            .w(px(tokens::RADIO_DOT))
                            .h(px(tokens::RADIO_DOT))
                            .rounded(px(tokens::RADIUS_FULL))
                            .bg(move || {
                                if selected() {
                                    palette.get().brand_ink
                                } else {
                                    transparent_black()
                                }
                            })
                            .transition_default(),
                    ),
            )
            .child(
                text(tr(appearance_label(mode)))
                    .role_body()
                    .text_color(move || palette.get().ink),
            ),
        palette,
    )
    .into_element()
}

/// One appearance choice: the mode, the palette, and the persisted mode move
/// together. The shell's appearance effect owns the palette write, so
/// `System` can re-resolve when the OS scheme changes; this handler writes
/// the immediate value too, so the press repaints in the same frame.
pub fn choose(model: Stored<UiModel>, state: UiState, mode: AppearanceMode) {
    model.with(|m| {
        m.rt.library.lock_or_recover().ui_flags.appearance = mode;
    });
    state.appearance.set(mode);
    state.palette.set(appearance_palette(mode));
}
