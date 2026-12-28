//! The app shell: the port of the egui frontend's chrome — `ui/frame.rs`'s
//! layout, `ui/chrome.rs`'s titlebar, `ui/sidebar.rs`'s nav panel and
//! `ui/playerbar.rs`'s control bar — onto the nsh element tree. Every color
//! reads the palette signal and every dimension the token store (ADR 0004);
//! the transport intents dispatch through the model's `rt.ui_transport` and
//! write no signal (the pump is the one writer).

pub mod layout;
pub mod player_bar;
pub mod sidebar;
pub mod title_bar;
pub use layout::install;

use nsh_core::prelude::*;

use riff_gui_nsh_theme::Palette;
use riff_gui_nsh_theme::tokens;

pub(crate) mod actions;
pub(crate) mod escape;
pub(crate) mod focus;
pub(crate) mod sheet;
pub(crate) mod shortcuts;
pub(crate) mod toasts;
pub(crate) mod tool_tabs;

pub(crate) use focus::{ChromeSlot, Dir, Shape, Slot, normalize, shape, step};

/// The traversal's focus as a chrome region or a listing holds it: the
/// shell's one focus signal, or [`Focus::OFF`] for a surface the arrows
/// cannot reach (the folder tree's rows, a playlist's entries, a smart
/// list's tracks).
///
/// The segments are [`Slot`]'s variants rather than separate signals kept
/// exclusive by hand, so a step writes one handle and every leaf asks the one
/// question it has — "does the focus stand on my slot?".
#[derive(Clone, Copy)]
pub struct Focus(Option<Signal<Option<Slot>>>);

impl Focus {
    /// A surface inside the traversal, over the shell's focus signal.
    #[must_use]
    pub(crate) fn on(focus: Signal<Option<Slot>>) -> Self {
        Self(Some(focus))
    }

    /// A surface outside the traversal. Its ring is a constant `false`, so no
    /// caller has to fabricate a signal that never fires.
    pub const OFF: Self = Self(None);

    /// Whether the traversal stands on `slot`. Reads the signal, so a call
    /// inside a render binding subscribes it (P0 correction 21).
    #[must_use]
    pub(crate) fn is(self, slot: Slot) -> bool {
        self.0.is_some_and(|focus| focus.get() == Some(slot))
    }

    /// The slot the traversal stands on, if any. A screen's reveal effect
    /// reads it (subscribing the effect) and scrolls only its own column.
    #[must_use]
    pub(crate) fn slot(self) -> Option<Slot> {
        self.0.and_then(|focus| focus.get())
    }

    /// Move the traversal cursor. A pointer press on a row writes the slot
    /// it lands on, so the click and the arrow keys share one selection.
    pub(crate) fn set(self, slot: Slot) {
        if let Some(focus) = self.0 {
            focus.set(Some(slot));
        }
    }
}

/// The ring's one treatment: a hairline border the palette's focus ring
/// paints while `focused` holds, invisible otherwise — so the border's box
/// is reserved at every moment and focus never shifts layout. The test's
/// closure may capture a non-`Copy` handle (a row's facts closure), hence
/// `Clone`.
pub(crate) fn ring_when<E: nsh_core::element::Interactive + nsh_core::element::Styled>(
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

/// The chrome cursor ring's paint: focused while the arrow cursor names
/// `slot`.
pub(crate) fn ring<E: nsh_core::element::Interactive + nsh_core::element::Styled>(
    element: E,
    slot: ChromeSlot,
    focus: Focus,
    palette: Signal<Palette>,
) -> E {
    ring_when(element, move || focus.is(Slot::Chrome(slot)), palette)
}

/// The native Tab ring: the same hairline and palette token as the cursor
/// ring, driven by the core's own `focus-visible` state (so a pointer press
/// does not paint it). The border is reserved at rest (transparent) and
/// only its colour changes on focus, so focus never shifts geometry.
pub(crate) fn tab_ring<E: nsh_core::element::Interactive + nsh_core::element::Styled>(
    element: E,
    palette: Signal<Palette>,
) -> E {
    element
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(transparent_black())
        .focus_visible(move |s| s.border_color(move || palette.get().focus_ring))
}

/// Scroll one stage row into the middle of its listing. Every reveal uses
/// this one call — the flat step's and each listing's effect — so the scroll
/// target cannot drift between them.
pub(crate) fn scroll_row_into_view(list: ElementRef, row: usize) {
    list.scroll_to_index(
        u32::try_from(row).unwrap_or(u32::MAX),
        percentage(0.5),
        px(0.0),
        false,
    );
}

/// The cursor reveal for a stage column: watch `len` so a shrunken listing
/// re-runs the clamp's landing, and scroll `list` only when the cursor stands
/// in `column`. The folder tree keeps its own offset-based reveal; its rows
/// are not a virtual list.
pub(crate) fn reveal_focused_row(
    focus: Focus,
    list: ElementRef,
    column: impl Fn() -> usize + 'static,
    len: impl Fn() -> usize + 'static,
) {
    effect(move || {
        let _ = len();
        if let Some(Slot::Stage { column: at, row }) = focus.slot()
            && at == column()
        {
            scroll_row_into_view(list, row);
        }
    });
}
