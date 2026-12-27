//! The About page: the version, the offline statement and the third-party
//! notices.

use nsh_core::prelude::*;
use riff_backend::domain::messages::SettingsKey;

use crate::bridge::state::UiState;
use crate::i18n::tr;
use crate::shell::tab_ring;
use crate::theme::motion::MotionWash;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

use super::{action_row, section, value_row};

/// The canonical license text the license name opens.
const LICENSE_URL: &str = "https://www.apache.org/licenses/LICENSE-2.0";

/// The license row: the project's real license, with its name opening the
/// canonical text.
fn license_row(state: UiState) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XL))
        .py(px(tokens::SPACE_SM))
        .test_id("about-license")
        .child(
            text(tr(SettingsKey::AboutLicense))
                .flex_1()
                .role_body()
                .text_color(move || palette.get().ink),
        )
        .child(tab_ring(
            text(tr(SettingsKey::AboutLicenseName))
                .on_press(move || {
                    drop(open_url(LICENSE_URL));
                })
                .test_id("about-license-link")
                .label(tr(SettingsKey::AboutOpenLicense))
                .role_body()
                .underline()
                .text_color(move || palette.get().brand_ink)
                .hover_wash()
                .hover(|s| s.text_color(move || palette.get().ink)),
            palette,
        ))
}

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
            tr(SettingsKey::AboutThisBuild),
            [
                value_row(
                    state,
                    "about-version",
                    tr(SettingsKey::AboutVersion),
                    env!("CARGO_PKG_VERSION"),
                )
                .into_element(),
                license_row(state).into_element(),
                value_row(
                    state,
                    "about-third-party",
                    tr(SettingsKey::AboutBundled),
                    tr(SettingsKey::AboutBundledValue),
                )
                .into_element(),
            ],
        ))
        .child(section(
            state,
            "settings-about-help",
            tr(SettingsKey::AboutHelp),
            [view()
                .flex_col()
                .gap(px(tokens::SPACE_XS))
                .py(px(tokens::SPACE_SM))
                .child(
                    action_row(
                        state,
                        "about-shortcuts",
                        tr(SettingsKey::AboutKeyboardShortcuts),
                        move || {
                            crate::shell::sheet::open(state);
                        },
                    )
                    .into_element(),
                )
                .child(
                    text(tr(SettingsKey::AboutShortcutsHint))
                        .role_label()
                        .text_color(move || palette.get().ink_3),
                )
                .into_element()],
        ))
        .child(section(
            state,
            "settings-about-privacy",
            tr(SettingsKey::AboutPrivacy),
            [view()
                .flex_col()
                .gap(px(tokens::SPACE_XS))
                .py(px(tokens::SPACE_SM))
                .child(
                    text(tr(SettingsKey::AboutOffline))
                        .role_body()
                        .text_color(move || palette.get().ink_2)
                        .test_id("about-offline"),
                )
                .child(
                    text(tr(SettingsKey::AboutLocalFirst))
                        .role_label()
                        .text_color(move || palette.get().ink_3),
                )
                .into_element()],
        ))
        .into_element()
}
