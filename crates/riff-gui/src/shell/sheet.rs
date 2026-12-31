//! The keyboard reference: a focus-contained sheet over the whole window,
//! opened by F1 or `?` and dismissed by Escape, its Close control or the
//! platform's own modal dismissal. Its siblings are the
//! [`super::license_sheet`], the enlarged spectrogram popup
//! (`screens::fidelity`) and the enlarged cover popup (`screens::inspector`),
//! and only one sheet is ever open: each opener refuses while a peer's flag
//! holds (see [`open`]).
//!
//! It is a `dialog()` — a Modal — rather than a bare overlay because the
//! modal is what confines Tab to the sheet on every desktop; a plain overlay
//! would leave the app's controls behind it in the Tab cycle. The content is
//! [`riff_gui_bridge::shortcuts`]'s table, so the keys it teaches are the keys the
//! handlers bind.
//!
//! Focus starts on Close. The opener bumps a one-shot clock and the Close
//! control consumes it in its first layout, when its node exists — the same
//! pattern Now Playing and Settings use, and the only one that works
//! headless (a spawned task's timeout is never polled there). The platform's
//! modal remembers the opener and gives it back when the sheet goes; the
//! shell's traversal cursor is never touched, so the logical opener is
//! restored by construction.

use nsh_core::prelude::*;
use riff_backend::domain::messages::ShellKey;

use riff_gui_bridge::state::UiState;
use riff_gui_model::i18n::{tr, tr_args};
use riff_gui_theme::Palette;
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

use super::sheet_seam::{self, Mount};
use riff_gui_bridge::shortcuts::{self, Group, Shortcut};
use riff_gui_theme::ring::tab_ring;

/// Open the sheet. The one writer of the open flag and the focus clock: the
/// key map, the About action and the Escape layer all call this or
/// [`dismiss`]. Refused while the license sheet, the spectrogram popup or the
/// cover popup covers the app (the one-sheet rule: refuse, never close the
/// peer).
pub(crate) fn open(state: UiState) {
    if state.shortcut_sheet.get_untracked()
        || super::license_sheet::is_open(state)
        || crate::screens::fidelity::is_spectrogram_open(state)
        || crate::screens::inspector::is_cover_open(state)
    {
        return;
    }
    sheet_seam::open(state.shortcut_sheet, state.shortcut_sheet_focus);
}

/// Close the sheet; true when it was open, so the Escape dispatcher knows
/// whether this layer consumed the key.
pub(crate) fn dismiss(state: UiState) -> bool {
    sheet_seam::dismiss(state.shortcut_sheet)
}

/// Whether the sheet currently covers the app. The global key map reads this
/// to stand down while it shows: the sheet's own controls, Escape and the
/// two openers are the only live keys.
pub(crate) fn is_open(state: UiState) -> bool {
    state.shortcut_sheet.get_untracked()
}

/// The sheet, mounted once by the shell; its `dynamic` presents the modal
/// only while the flag holds, and leaving the modal out is the dismissal
/// every desktop understands.
pub(crate) fn sheet(state: UiState) -> impl IntoElement {
    sheet_seam::mount(
        state.shortcut_sheet,
        state.shortcut_sheet_focus,
        state.palette,
        Mount {
            id: "shortcut-sheet",
            card_id: "shortcut-sheet-card",
            body_id: "shortcut-sheet-body",
            close_id: "shortcut-sheet-close",
            label: || tr(ShellKey::ShortcutsTitle),
            close_label: || tr(ShellKey::ShortcutsClose),
            close_text: || tr(ShellKey::ShortcutsCloseButton),
            note: Some(|| tr(ShellKey::ShortcutsMacNote)),
            width: tokens::SHORTCUT_SHEET_W,
            height: tokens::SHORTCUT_SHEET_MAX_H,
        },
        body,
    )
}

/// The six groups and their rows, in [`Group::ALL`]'s order.
fn body(palette: Signal<Palette>) -> Vec<AnyElement> {
    let mut children = Vec::new();
    for group in Group::ALL {
        children.push(
            text(tr(group.label()))
                .role_label_strong()
                .text_color(move || palette.get().ink_2)
                .test_id("shortcut-group")
                .into_element(),
        );
        for shortcut in shortcuts::ALL
            .iter()
            .filter(|shortcut| shortcut.group == group)
        {
            children.push(row(*shortcut, palette).into_element());
        }
    }
    children
}

/// One binding: the keys held open in their column, then what they do.
fn row(shortcut: Shortcut, palette: Signal<Palette>) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_LG))
        .py(px(tokens::SPACE_XS))
        .test_id("shortcut-row")
        .label(tr_args(
            ShellKey::ShortcutsRowAria,
            &[
                ("keys", shortcut.keys.to_owned()),
                ("action", tr(shortcut.action)),
            ],
        ))
        .child(
            text(shortcut.keys)
                .w(px(tokens::SHORTCUT_KEY_W))
                .role_label_strong()
                .text_color(move || palette.get().ink),
        )
        .child(
            text(tr(shortcut.action))
                .flex_1()
                .role_body()
                .text_color(move || palette.get().ink_2),
        )
}
