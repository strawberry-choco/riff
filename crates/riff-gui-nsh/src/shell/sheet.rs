//! The keyboard reference: a focus-contained sheet over the whole window,
//! opened by F1 or `?` and dismissed by Escape, its Close control or the
//! platform's own modal dismissal.
//!
//! It is a `dialog()` — a Modal — rather than a bare overlay because the
//! modal is what confines Tab to the sheet on every desktop; a plain overlay
//! would leave the app's controls behind it in the Tab cycle. The content is
//! [`super::shortcuts`]'s table, so the keys it teaches are the keys the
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

use crate::bridge::state::UiState;
use crate::i18n::{tr, tr_args};
use riff_gui_nsh_theme::Palette;
use riff_gui_nsh_theme::motion::MotionWash;
use riff_gui_nsh_theme::tokens;
use riff_gui_nsh_theme::type_roles::TypeRole;

use super::shortcuts::{self, Group, Shortcut};
use riff_gui_nsh_theme::ring::tab_ring;

/// Open the sheet. The one writer of the open flag and the focus clock: the
/// key map, the About action and the Escape layer all call this or
/// [`dismiss`].
pub(crate) fn open(state: UiState) {
    if state.shortcut_sheet.get_untracked() {
        return;
    }
    state.shortcut_sheet.set(true);
    state
        .shortcut_sheet_focus
        .update(|request| *request = request.wrapping_add(1));
}

/// Close the sheet; true when it was open, so the Escape dispatcher knows
/// whether this layer consumed the key.
pub(crate) fn dismiss(state: UiState) -> bool {
    if !state.shortcut_sheet.get_untracked() {
        return false;
    }
    state.shortcut_sheet.set(false);
    true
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
    let close = element_ref();
    let palette = state.palette;
    dynamic(move || {
        state.shortcut_sheet.get().then(|| {
            nsh_base::dialog()
                .test_id("shortcut-sheet")
                .label(tr(ShellKey::ShortcutsTitle))
                .animation(if riff_gui_nsh_theme::motion::wants_reduced_motion() {
                    nsh_core::ModalAnimation::None
                } else {
                    nsh_core::ModalAnimation::Fade
                })
                .close_on_escape(true)
                .on_cancel(move || {
                    let _ = dismiss(state);
                })
                .child(
                    view()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .p(px(tokens::SPACE_XXL))
                        .bg(move || palette.get().background)
                        .child(
                            view()
                                .w(px(tokens::SHORTCUT_SHEET_W))
                                .h(px(tokens::SHORTCUT_SHEET_MAX_H))
                                .flex_col()
                                .test_id("shortcut-sheet-card")
                                .rounded(px(tokens::RADIUS_MD))
                                .border(px(tokens::BORDER_HAIRLINE))
                                .border_color(move || palette.get().border)
                                .bg(move || palette.get().surface)
                                .child(header(state, close, palette))
                                .child(
                                    scroll()
                                        .flex_1()
                                        .flex_col()
                                        .p(px(tokens::SPACE_XL))
                                        .gap(px(tokens::SPACE_LG))
                                        .test_id("shortcut-sheet-body")
                                        .children(body(palette)),
                                ),
                        ),
                )
        })
    })
}

/// The card's head: what this is, the one platform caveat, and Close.
fn header(state: UiState, close: ElementRef, palette: Signal<Palette>) -> impl IntoElement {
    view()
        .flex_col()
        .gap(px(tokens::SPACE_XS))
        .p(px(tokens::SPACE_XL))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().border)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_MD))
                .child(
                    text(tr(ShellKey::ShortcutsTitle))
                        .flex_1()
                        .role_headline()
                        .text_color(move || palette.get().ink),
                )
                .child(tab_ring(
                    view()
                        .element_ref(&close)
                        .on_layout(move |_: &Bounds<Points>| {
                            if state.shortcut_sheet_focus.get_untracked() != 0 {
                                state.shortcut_sheet_focus.set(0);
                                close.focus();
                            }
                        })
                        .on_press(move || {
                            let _ = dismiss(state);
                        })
                        .test_id("shortcut-sheet-close")
                        .label(tr(ShellKey::ShortcutsClose))
                        .px(px(tokens::SPACE_MD))
                        .py(px(tokens::SPACE_XS))
                        .rounded(px(tokens::RADIUS_SM))
                        .hover_wash()
                        .hover(|s| s.bg(move || palette.get().row_hover))
                        .child(
                            text(tr(ShellKey::ShortcutsCloseButton))
                                .role_label_strong()
                                .text_color(move || palette.get().ink),
                        ),
                    palette,
                )),
        )
        .child(
            text(tr(ShellKey::ShortcutsMacNote))
                .role_label()
                .text_color(move || palette.get().ink_3),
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
