//! The About page: the version, the offline statement and the third-party
//! notices. The license row's name opens the in-app license sheet; the
//! bundled components' license names open their canonical texts, and the
//! dual-licensed engine's opens the sheet where both texts are linked.

use nsh_core::prelude::*;
use riff_backend::domain::messages::SettingsKey;

use riff_gui_bridge::state::UiState;
use riff_gui_model::i18n::tr;
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::ring::tab_ring;
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

use super::{action_row, section, value_row};

/// The license row: the project's real license, with its name opening the
/// in-app license sheet.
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
                    riff_gui_shell::license_sheet::open(state);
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
/// license it ships under, and where its license name leads — the canonical
/// text it opens, or `None` for the in-app license sheet when the license
/// has more than one text to show.
#[derive(Clone, Copy)]
struct Notice {
    /// The row's headless test id.
    id: &'static str,
    /// The pressable license name's headless test id.
    link_id: &'static str,
    /// The component's name, as it is branded.
    name: &'static str,
    /// The license's name, shown and linked.
    license: &'static str,
    /// The canonical license text the name opens; `None` opens the license
    /// sheet.
    url: Option<&'static str>,
}

/// The bundled components and the license each ships under.
const LICENSE_NOTICES: [Notice; 4] = [
    Notice {
        id: "about-notice-plex",
        link_id: "about-notice-plex-license",
        name: "IBM Plex Sans",
        license: "SIL Open Font License 1.1",
        url: Some("https://openfontlicense.org"),
    },
    Notice {
        id: "about-notice-lucide",
        link_id: "about-notice-lucide-license",
        name: "Lucide icons",
        license: "ISC License",
        url: Some("https://opensource.org/licenses/ISC"),
    },
    Notice {
        id: "about-notice-nsh",
        link_id: "about-notice-nsh-license",
        name: "nsh",
        license: "Apache License 2.0",
        url: Some(riff_gui_shell::license_sheet::APACHE_LICENSE_URL),
    },
    Notice {
        id: "about-notice-chromaprint-next",
        link_id: "about-notice-chromaprint-next-license",
        name: "chromaprint-next",
        license: "MIT AND LGPL-2.1-or-later",
        url: None,
    },
];

/// One bundled component's notice row: the component's name on the left,
/// the license's name on the right, opening its canonical text or the
/// license sheet.
fn notice_row(state: UiState, notice: &Notice) -> impl IntoElement {
    let Notice {
        id,
        link_id,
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
                .on_press(move || match url {
                    Some(url) => drop(open_url(url)),
                    None => riff_gui_shell::license_sheet::open(state),
                })
                .test_id(link_id)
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
                            riff_gui_shell::sheet::open(state);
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
