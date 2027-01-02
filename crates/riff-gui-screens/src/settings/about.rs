//! The About page: the version, the manual update check, the static links,
//! the offline statement and the third-party notices. The license row's name
//! opens the in-app license sheet; the bundled components' license names open
//! their canonical texts, and the dual-licensed engine's opens the sheet
//! where both texts are linked. The update check never opens a URL itself:
//! the download button and both links point only at the two hardcoded
//! constants below.

use nsh_core::prelude::*;
use riff_backend::composition::deep_fidelity_available;
use riff_backend::domain::messages::SettingsKey;

use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;
use riff_gui_model::UpdateCheckState;
use riff_gui_model::i18n::{tr, tr_args};
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::ring::tab_ring;
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

use super::{action_row, primary_row, section, status_line, value_row};

/// The project's homepage. Never sourced from a remote payload.
const HOMEPAGE_URL: &str = "https://strawberry-choco.github.io/riff";

/// The project's repository. Never sourced from a remote payload.
const REPO_URL: &str = "https://github.com/strawberry-choco/riff";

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

/// The deep lossless verification notice, listed only when the build compiled
/// the feature in (its bundled component ships unmodified under MPL-2.0).
/// The name is user-facing language, not the library's name.
const DEEP_LOSS_VERIFICATION_NOTICE: Notice = Notice {
    id: "about-notice-deep-loss-verification",
    link_id: "about-notice-deep-loss-verification-license",
    name: "Deep lossless verification",
    license: "Mozilla Public License 2.0",
    url: Some("https://www.mozilla.org/MPL/2.0/"),
};

/// The bundled components for this build: the static notices plus deep
/// lossless verification when `deep-fidelity` is compiled in. The static
/// notices keep their order and ids; a build without the feature omits deep
/// lossless verification entirely.
fn license_notices() -> Vec<Notice> {
    let mut notices = LICENSE_NOTICES.to_vec();
    if deep_fidelity_available() {
        notices.push(DEEP_LOSS_VERIFICATION_NOTICE);
    }
    notices
}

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

/// The manual update-check card: the check button, its inline status line
/// and the always-visible download button.
///
/// The whole card is rebuilt inside a `dynamic` subscribed to
/// `state.update_check`, so the status line and the button label react when
/// the pump lands a settled outcome. The request guard ignores a second
/// press while checking; the button's test id stays stable.
fn updates_section(model: Stored<UiModel>, state: UiState) -> impl IntoElement {
    dynamic(move || {
        let palette = state.palette;
        let update = state.update_check.get();
        let checking = update == UpdateCheckState::Checking;
        let check_label = if checking {
            SettingsKey::AboutChecking
        } else {
            SettingsKey::AboutCheckUpdate
        };
        let status = match update {
            UpdateCheckState::Idle => None,
            UpdateCheckState::Checking => Some(tr(SettingsKey::AboutChecking)),
            UpdateCheckState::UpToDate => Some(tr_args(
                SettingsKey::AboutUpToDate,
                &[("version", env!("CARGO_PKG_VERSION").to_owned())],
            )),
            UpdateCheckState::Available { version } => Some(tr_args(
                SettingsKey::AboutUpdateAvailable,
                &[("version", version)],
            )),
            UpdateCheckState::Unavailable => Some(tr(SettingsKey::AboutCheckUnavailable)),
        };
        section(
            state,
            "settings-about-updates",
            SettingsKey::AboutUpdates,
            [
                view()
                    .flex_col()
                    .gap(px(tokens::SPACE_XS))
                    .py(px(tokens::SPACE_SM))
                    .child(action_row(
                        state,
                        "about-check-update",
                        check_label,
                        move || {
                            riff_gui_bridge::update_check::request(model, state);
                        },
                    ))
                    .child(status_line(palette, status, "about-update-status"))
                    .into_element(),
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(tokens::SPACE_XL))
                    .py(px(tokens::SPACE_SM))
                    .child(
                        text(tr(SettingsKey::AboutDownloadHint))
                            .flex_1()
                            .role_body()
                            .text_color(move || palette.get().ink),
                    )
                    .child(primary_row(
                        state,
                        "about-download-update",
                        SettingsKey::AboutDownloadUpdate,
                        move || {
                            drop(open_url(HOMEPAGE_URL));
                        },
                    ))
                    .into_element(),
            ],
        )
    })
}

/// One static link row: the destination's name on the left and the link text
/// on the right, opening its hardcoded URL in the platform's browser.
fn link_row(
    state: UiState,
    id: &'static str,
    label: SettingsKey,
    link_id: &'static str,
    link: &'static str,
    url: &'static str,
) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XL))
        .py(px(tokens::SPACE_SM))
        .test_id(id)
        .child(
            text(tr(label))
                .flex_1()
                .role_body()
                .text_color(move || palette.get().ink),
        )
        .child(tab_ring(
            text(link)
                .on_press(move || {
                    drop(open_url(url));
                })
                .test_id(link_id)
                .label(link)
                .role_body()
                .underline()
                .text_color(move || palette.get().brand_ink)
                .hover_wash()
                .hover(|s| s.text_color(move || palette.get().ink)),
            palette,
        ))
}

/// The static links card: the homepage and repository rows, each opening its
/// hardcoded URL.
fn links_section(state: UiState) -> impl IntoElement {
    section(
        state,
        "settings-about-links",
        SettingsKey::AboutLinks,
        [
            link_row(
                state,
                "about-homepage",
                SettingsKey::AboutHomepage,
                "about-homepage-link",
                "strawberry-choco.github.io/riff",
                HOMEPAGE_URL,
            )
            .into_element(),
            link_row(
                state,
                "about-repo",
                SettingsKey::AboutRepository,
                "about-repo-link",
                "github.com/strawberry-choco/riff",
                REPO_URL,
            )
            .into_element(),
        ],
    )
}

/// The page.
pub fn page(model: Stored<UiModel>, state: UiState) -> AnyElement {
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
        .child(updates_section(model, state))
        .child(links_section(state))
        .child(section(
            state,
            "settings-about-licenses",
            SettingsKey::AboutBundled,
            license_notices()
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
