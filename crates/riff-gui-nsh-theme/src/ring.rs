//! The focus-ring treatment: the one hairline border every focus ring in the
//! app paints, home to the theme crate so a widget reaches it without naming
//! the shell (the widget crate may depend on the theme crate and nothing else
//! in the frontend).
//!
//! Two drivers share the treatment: [`ring_when`] follows a caller's own
//! `focused` state (the shell's arrow cursor ring is one such caller), and
//! [`tab_ring`] follows the core's `focus-visible` state (so a pointer press
//! never paints it). Both reserve the hairline's box at rest, so focus never
//! shifts layout.

use nsh_core::element::{Interactive, Styled};
use nsh_core::prelude::*;

use crate::Palette;
use crate::tokens;

/// The ring's one treatment: a hairline border the palette's focus ring
/// paints while `focused` holds, invisible otherwise — so the border's box
/// is reserved at every moment and focus never shifts layout. The test's
/// closure may capture a non-`Copy` handle (a row's facts closure), hence
/// `Clone`.
pub fn ring_when<E: Interactive + Styled>(
    element: E,
    focused: impl Fn() -> bool + Clone + 'static,
    palette: Signal<Palette>,
) -> E {
    let focused = move || focused();
    element
        .project_focused(focused.clone())
        .border(px(tokens::BORDER_HAIRLINE))
        .rounded(px(tokens::RADIUS_SM))
        .border_color(move || {
            if focused() {
                palette.get().focus_ring
            } else {
                transparent_black()
            }
        })
}

/// The native Tab ring: the same hairline and palette token as the cursor
/// ring, driven by the core's own `focus-visible` state (so a pointer press
/// does not paint it). The border is reserved at rest (transparent) and
/// only its colour changes on focus, so focus never shifts geometry.
pub fn tab_ring<E: Interactive + Styled>(element: E, palette: Signal<Palette>) -> E {
    element
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(transparent_black())
        .focus_visible(move |s| s.border_color(move || palette.get().focus_ring))
}
