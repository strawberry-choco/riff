//! The About page: the version, the offline statement and the third-party
//! notices.

use nsh_core::prelude::*;

use crate::bridge::state::UiState;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

use super::{action_row, section, value_row};

/// The page.
pub fn page(state: UiState) -> AnyElement {
    let palette = state.palette;
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XXL))
        .test_id("settings-about")
        .child(section(
            state,
            "settings-about-build",
            "This build",
            [
                value_row(
                    state,
                    "about-version",
                    "Version",
                    env!("CARGO_PKG_VERSION"),
                )
                .into_element(),
                value_row(state, "about-license", "License", "MIT").into_element(),
                value_row(
                    state,
                    "about-third-party",
                    "Bundled",
                    "Inter, Lucide icons, nsh",
                )
                .into_element(),
            ],
        ))
        .child(section(
            state,
            "settings-about-help",
            "Help",
            [view()
                .flex_col()
                .gap(px(tokens::SPACE_XS))
                .py(px(tokens::SPACE_SM))
                .child(
                    action_row(state, "about-shortcuts", "Keyboard shortcuts", move || {
                        crate::shell::sheet::open(state);
                    })
                    .into_element(),
                )
                .child(
                    text("The same reference opens with F1 or ? from anywhere in riff.")
                        .role_label()
                        .text_color(move || palette.get().ink_3),
                )
                .into_element()],
        ))
        .child(section(
            state,
            "settings-about-privacy",
            "Privacy",
            [view()
                .flex_col()
                .gap(px(tokens::SPACE_XS))
                .py(px(tokens::SPACE_SM))
                .child(
                    text("riff works offline. Nothing about your listening leaves this computer.")
                        .role_body()
                        .text_color(move || palette.get().ink_2)
                        .test_id("about-offline"),
                )
                .child(
                    text("A local-first music player: your library, playlists and settings stay on this machine.")
                        .role_label()
                        .text_color(move || palette.get().ink_3),
                )
                .into_element()],
        ))
        .into_element()
}
