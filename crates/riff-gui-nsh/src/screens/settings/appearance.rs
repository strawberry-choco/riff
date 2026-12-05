//! The Appearance page: dark, light, system, the two high-contrast
//! variants, and Reduce Motion. Every choice writes the palette signal, so
//! the whole shell repaints without a restart.

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;

use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::model::AppearanceMode;
use crate::shell::tab_ring;
use crate::theme::motion::MotionWash;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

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
            "Theme",
            AppearanceMode::ALL
                .iter()
                .map(|mode| theme_row(model, state, *mode)),
        ))
        .child(section(
            state,
            "settings-appearance-motion",
            "Motion",
            [toggle_row(
                state,
                "settings-reduce-motion",
                "Reduce motion",
                "Suppress non-essential transitions.",
                reduce_motion,
                move |on| {
                    model.with(|m| {
                        m.rt.library.lock_or_recover().ui_flags.reduce_motion = on;
                    });
                    crate::theme::motion::set_reduce_motion(on);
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
            .test_id(&format!(
                "settings-appearance-{}",
                mode.label().to_lowercase().replace(' ', "-")
            ))
            .label(mode.label())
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
                            palette.get().brand_primary
                        } else {
                            palette.get().border
                        }
                    })
                    .child(
                        view()
                            .w(px(tokens::RADIO_DOT))
                            .h(px(tokens::RADIO_DOT))
                            .rounded(px(tokens::RADIUS_FULL))
                            .bg(move || {
                                if selected() {
                                    palette.get().brand_primary
                                } else {
                                    transparent_black()
                                }
                            }),
                    ),
            )
            .child(
                text(mode.label())
                    .role_body()
                    .text_color(move || palette.get().ink),
            ),
        palette,
    )
    .into_element()
}

/// One appearance choice: the mode, the palette, and the persisted High
/// Contrast flag move together.
pub fn choose(model: Stored<UiModel>, state: UiState, mode: AppearanceMode) {
    let high_contrast = matches!(
        mode,
        AppearanceMode::DarkHighContrast | AppearanceMode::LightHighContrast
    );
    model.with(|m| {
        m.rt.library.lock_or_recover().ui_flags.high_contrast = high_contrast;
    });
    state.appearance.set(mode);
    state.palette.set(mode.palette());
}
