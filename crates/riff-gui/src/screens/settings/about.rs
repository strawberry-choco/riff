//! The About page: the version, the offline statement and the third-party
//! notices.

use nsh_core::prelude::*;
use riff_backend::domain::messages::SettingsKey;

use crate::bridge::state::UiState;
use crate::i18n::tr;
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::ring::tab_ring;
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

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

/// One bundled component's license notice: the component's name, the
/// license it ships under, and the canonical text the license name opens.
#[derive(Clone, Copy)]
struct Notice {
    /// The row's headless test id.
    id: &'static str,
    /// The component's name, as it is branded.
    name: &'static str,
    /// The license's name, shown and linked.
    license: &'static str,
    /// The canonical license text the name opens.
    url: &'static str,
}

/// The bundled components and the license each ships under.
const LICENSE_NOTICES: [Notice; 3] = [
    Notice {
        id: "about-notice-plex",
        name: "IBM Plex Sans",
        license: "SIL Open Font License 1.1",
        url: "https://openfontlicense.org",
    },
    Notice {
        id: "about-notice-lucide",
        name: "Lucide",
        license: "ISC License",
        url: "https://opensource.org/licenses/ISC",
    },
    Notice {
        id: "about-notice-nsh",
        name: "nsh",
        license: "Apache License 2.0",
        url: LICENSE_URL,
    },
];

/// One bundled component's notice row: the component's name on the left,
/// the license's name opening the canonical text on the right.
fn notice_row(state: UiState, notice: &Notice) -> impl IntoElement {
    let Notice {
        id,
        name,
        license,
        url,
    } = *notice;
    let palette = state.palette;
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XL))
        .py(px(tokens::SPACE_SM))
        .test_id(id)
        .child(
            text(name)
                .flex_1()
                .role_body()
                .text_color(move || palette.get().ink),
        )
        .child(tab_ring(
            text(license)
                .on_press(move || {
                    drop(open_url(url));
                })
                .label(license)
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
            SettingsKey::AboutThisBuild,
            [
                value_row(
                    state,
                    "about-version",
                    SettingsKey::AboutVersion,
                    env!("CARGO_PKG_VERSION"),
                )
                .into_element(),
                license_row(state).into_element(),
            ],
        ))
        .child(section(
            state,
            "settings-about-licenses",
            SettingsKey::AboutBundled,
            LICENSE_NOTICES
                .iter()
                .map(|notice| notice_row(state, notice).into_element()),
        ))
        .child(section(
            state,
            "settings-about-help",
            SettingsKey::AboutHelp,
            [view()
                .flex_col()
                .gap(px(tokens::SPACE_XS))
                .py(px(tokens::SPACE_SM))
                .child(
                    action_row(
                        state,
                        "about-shortcuts",
                        SettingsKey::AboutKeyboardShortcuts,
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
            SettingsKey::AboutPrivacy,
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
