//! The one shell sheet seam: the session state and the `dialog()` mount the
//! keyboard reference, the license sheet, the enlarged spectrogram popup and
//! the enlarged cover popup share. Each surface owns one flag and one focus
//! clock, and both are written only by that surface's helpers; a sheet that
//! covers the app refuses every other opener (see the one-sheet rule in
//! [`super::sheet::open`] and [`super::license_sheet::open`], and
//! `screens::fidelity::open_spectrogram` and
//! `screens::inspector::open_cover_popup`).

use nsh_core::prelude::*;
use riff_gui_theme::Palette;
use riff_gui_theme::motion::MotionWash;
use riff_gui_theme::ring::tab_ring;
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

/// One sheet's mount: its identity, its card size and its rendered head and
/// body.
pub(crate) struct Mount {
    /// The modal's headless test id.
    pub id: &'static str,
    /// The card's headless test id.
    pub card_id: &'static str,
    /// The scroll body's headless test id.
    pub body_id: &'static str,
    /// The Close control's headless test id.
    pub close_id: &'static str,
    /// The sheet's title and accessible name.
    pub label: fn() -> String,
    /// Close's accessible name.
    pub close_label: fn() -> String,
    /// Close's visible text.
    pub close_text: fn() -> String,
    /// An optional quiet note under the title (the keyboard reference's
    /// platform caveat).
    pub note: Option<fn() -> String>,
    /// The card's width in points.
    pub width: f32,
    /// The card's height cap in points.
    pub height: f32,
}

/// Open one sheet: set its flag and bump its one-shot focus clock. The caller
/// decides whether opening is allowed (a held flag or a peer surface is a
/// refusal, never a write).
pub(crate) fn open(flag: Signal<bool>, focus: Signal<u64>) {
    flag.set(true);
    focus.update(|request| *request = request.wrapping_add(1));
}

/// Close one sheet; true when it was open.
pub(crate) fn dismiss(flag: Signal<bool>) -> bool {
    if !flag.get_untracked() {
        return false;
    }
    flag.set(false);
    true
}

/// Mount one sheet. The `dynamic` presents the modal only while the flag
/// holds, and leaving the modal out is the dismissal every desktop
/// understands. The opener's focus clock is consumed by Close's first
/// layout; the platform's modal remembers the opener and gives it back.
pub(crate) fn mount(
    flag: Signal<bool>,
    focus: Signal<u64>,
    palette: Signal<Palette>,
    mount: Mount,
    body: impl Fn(Signal<Palette>) -> Vec<AnyElement> + Copy + 'static,
) -> impl IntoElement {
    let close = element_ref();
    dynamic(move || {
        flag.get().then(|| {
            nsh_base::dialog()
                .test_id(mount.id)
                .label((mount.label)())
                .animation(if riff_gui_theme::motion::wants_reduced_motion() {
                    nsh_core::ModalAnimation::None
                } else {
                    nsh_core::ModalAnimation::Fade
                })
                .close_on_escape(true)
                .on_cancel(move || {
                    let _ = dismiss(flag);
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
                                .w(px(mount.width))
                                .h(px(mount.height))
                                .flex_col()
                                .test_id(mount.card_id)
                                .rounded(px(tokens::RADIUS_MD))
                                .border(px(tokens::BORDER_HAIRLINE))
                                .border_color(move || palette.get().border)
                                .bg(move || palette.get().surface)
                                .child(header(close, focus, flag, palette, &mount))
                                .child(
                                    scroll()
                                        .flex_1()
                                        .flex_col()
                                        .p(px(tokens::SPACE_XL))
                                        .gap(px(tokens::SPACE_LG))
                                        .test_id(mount.body_id)
                                        .children(body(palette)),
                                ),
                        ),
                )
        })
    })
}

/// The card's head: the title, an optional note under it, and Close.
fn header(
    close: ElementRef,
    focus: Signal<u64>,
    flag: Signal<bool>,
    palette: Signal<Palette>,
    mount: &Mount,
) -> impl IntoElement {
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
                    text((mount.label)())
                        .flex_1()
                        .role_headline()
                        .text_color(move || palette.get().ink),
                )
                .child(tab_ring(
                    view()
                        .element_ref(&close)
                        .on_layout(move |_: &Bounds<Points>| {
                            if focus.get_untracked() != 0 {
                                focus.set(0);
                                close.focus();
                            }
                        })
                        .on_press(move || {
                            let _ = dismiss(flag);
                        })
                        .test_id(mount.close_id)
                        .label((mount.close_label)())
                        .px(px(tokens::SPACE_MD))
                        .py(px(tokens::SPACE_XS))
                        .rounded(px(tokens::RADIUS_SM))
                        .hover_wash()
                        .hover(|s| s.bg(move || palette.get().row_hover))
                        .child(
                            text((mount.close_text)())
                                .role_label_strong()
                                .text_color(move || palette.get().ink),
                        ),
                    palette,
                )),
        )
        .children(mount.note.map(|note| {
            text(note())
                .role_label()
                .text_color(move || palette.get().ink_3)
        }))
}
