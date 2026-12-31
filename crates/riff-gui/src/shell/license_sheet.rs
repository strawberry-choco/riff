//! The license sheet: a focus-contained sheet over the whole window, opened
//! by the About page's license name and dismissed by Escape, its Close
//! control or the platform's own modal dismissal. Its siblings are the
//! [`super::sheet`] keyboard reference, the enlarged spectrogram popup
//! (`screens::fidelity`) and the enlarged cover popup (`screens::inspector`),
//! and only one sheet is ever open: each opener refuses while a peer's flag
//! holds (see [`open`]).
//!
//! The body renders the license as links, not as inlined text copies: the
//! Apache-2.0 canonical URL, then the chromaprint-next section with the
//! vendored attribution notice (plain text, English-only, never translated)
//! and links to the crate's MIT and LGPL-2.1 license files at the pinned
//! upstream commit. Each link hands its URL to the platform's URL opener.
//!
//! It shares the keyboard reference's modal mechanics through
//! [`super::sheet_seam`]: the same `dialog()` mount, the same Escape
//! reporting, the same focus clock on Close and the same reduced-motion
//! switch.

use nsh_core::prelude::*;
use riff_backend::domain::messages::SettingsKey;

use crate::bridge::state::UiState;
use riff_gui_model::i18n::tr;
use riff_gui_theme::Palette;
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::ring::tab_ring;
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

use super::sheet_seam::{self, Mount};

/// riff's own canonical Apache-2.0 license text (also the About page's nsh
/// row link).
pub(crate) const APACHE_LICENSE_URL: &str = "https://www.apache.org/licenses/LICENSE-2.0";

/// chromaprint-next's MIT license file at the pinned upstream commit.
const CHROMAPRINT_MIT_URL: &str = "https://raw.githubusercontent.com/attilagyorffy/chromaprint-next/8a952942731aad8751aff27356ad0924e8565162/chromaprint-next/LICENSE-MIT";

/// chromaprint-next's LGPL-2.1 license file at the same pinned commit.
const CHROMAPRINT_LGPL_URL: &str = "https://raw.githubusercontent.com/attilagyorffy/chromaprint-next/8a952942731aad8751aff27356ad0924e8565162/chromaprint-next/LICENSE-LGPL-2.1";

/// The vendored attribution notice, rendered verbatim as plain text (it is
/// English-only by design: a legal notice, not a translated surface).
const CHROMAPRINT_NOTICE: &str = include_str!("../../assets/licenses/chromaprint-next/NOTICE.txt");

/// Open the sheet. The one writer of the open flag and the focus clock:
/// the About action and the Escape layer all call this or [`dismiss`].
/// Refused while the keyboard reference, the spectrogram popup or the cover
/// popup covers the app (the one-sheet rule: refuse, never close the peer).
pub(crate) fn open(state: UiState) {
    if state.license_sheet.get_untracked()
        || super::sheet::is_open(state)
        || crate::screens::fidelity::is_spectrogram_open(state)
        || crate::screens::inspector::is_cover_open(state)
    {
        return;
    }
    sheet_seam::open(state.license_sheet, state.license_sheet_focus);
}

/// Close the sheet; true when it was open, so the Escape dispatcher knows
/// whether this layer consumed the key.
pub(crate) fn dismiss(state: UiState) -> bool {
    sheet_seam::dismiss(state.license_sheet)
}

/// Whether the sheet currently covers the app. The global key map reads this
/// to stand down while it shows.
pub(crate) fn is_open(state: UiState) -> bool {
    state.license_sheet.get_untracked()
}

/// The sheet, mounted once by the shell; its `dynamic` presents the modal
/// only while the flag holds, and leaving the modal out is the dismissal
/// every desktop understands.
pub(crate) fn sheet(state: UiState) -> impl IntoElement {
    sheet_seam::mount(
        state.license_sheet,
        state.license_sheet_focus,
        state.palette,
        Mount {
            id: "license-sheet",
            card_id: "license-sheet-card",
            body_id: "license-sheet-body",
            close_id: "license-sheet-close",
            label: || tr(SettingsKey::AboutLicenses),
            close_label: || tr(SettingsKey::AboutLicensesClose),
            close_text: || tr(SettingsKey::AboutLicensesCloseButton),
            note: None,
            width: tokens::SHORTCUT_SHEET_W,
            height: tokens::SHORTCUT_SHEET_MAX_H,
        },
        body,
    )
}

/// The sheet's body, in order: the Apache link row, then the
/// chromaprint-next section — heading, the verbatim attribution notice and
/// its MIT and LGPL-2.1 link rows.
fn body(palette: Signal<Palette>) -> Vec<AnyElement> {
    vec![
        license_link(
            palette,
            "license-sheet-apache",
            || tr(SettingsKey::AboutApacheLicenseLink),
            APACHE_LICENSE_URL,
        )
        .into_element(),
        text(tr(SettingsKey::AboutChromaprintNext))
            .role_label_strong()
            .text_color(move || palette.get().ink_2)
            .test_id("license-sheet-chromaprint")
            .into_element(),
        text(CHROMAPRINT_NOTICE)
            .role_label()
            .text_color(move || palette.get().ink_3)
            .test_id("license-sheet-notice")
            .into_element(),
        license_link(
            palette,
            "license-sheet-mit",
            || tr(SettingsKey::AboutMitLicenseLink),
            CHROMAPRINT_MIT_URL,
        )
        .into_element(),
        license_link(
            palette,
            "license-sheet-lgpl",
            || tr(SettingsKey::AboutLgplLicenseLink),
            CHROMAPRINT_LGPL_URL,
        )
        .into_element(),
    ]
}

/// One license link row: pressable text that hands its canonical text to the
/// platform's URL opener. Styled like the About page's license name.
fn license_link(
    palette: Signal<Palette>,
    id: &'static str,
    label: impl Fn() -> String,
    url: &'static str,
) -> impl IntoElement {
    let visible = label();
    tab_ring(
        text(visible.clone())
            .on_press(move || {
                drop(open_url(url));
            })
            .test_id(id)
            .label(visible)
            .role_body()
            .underline()
            .text_color(move || palette.get().brand_ink)
            .hover_wash()
            .hover(|s| s.text_color(move || palette.get().ink)),
        palette,
    )
}
