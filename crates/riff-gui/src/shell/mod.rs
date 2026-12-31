//! The app shell: the port of the egui frontend's chrome — `ui/frame.rs`'s
//! layout, `ui/chrome.rs`'s titlebar, `ui/sidebar.rs`'s nav panel and
//! `ui/playerbar.rs`'s control bar — onto the nsh element tree. Every color
//! reads the palette signal and every dimension the token store (ADR 0004);
//! the transport intents dispatch through the model's `rt.ui_transport` and
//! write no signal (the pump is the one writer).

pub mod layout;
pub mod player_bar;
pub mod sidebar;
pub mod surfaces;
pub mod title_bar;
pub use layout::install;
pub use surfaces::{QueueRefs, StageOccupant, StageRefs, Surfaces};

use nsh_core::prelude::*;

use riff_gui_theme::Palette;

pub(crate) mod actions;
pub(crate) mod focus;
pub(crate) mod license_sheet;
pub(crate) mod sheet;
pub(crate) mod sheet_seam;
pub(crate) mod toasts;
pub(crate) mod tool_tabs;
pub(crate) mod tree;

pub(crate) use focus::{ChromeSlot, Dir, Shape, Slot, chrome_slots, normalize, step};
pub(crate) use tree::{TreeStep, reveal_folder_row, tree_step};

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

    /// The focus predicate the bridge's row builder takes as data: whether
    /// the traversal stands on the row at `index` of the listing drawn in
    /// `column`. The shell maps the `(column, index)` pair onto its own
    /// [`Slot`], so the row builder never names the shell's focus type.
    #[must_use]
    pub(crate) fn row_focus(self, column: usize) -> riff_gui_bridge::rows::RowFocus {
        std::sync::Arc::new(move |index| self.is(row_slot(column, index)))
    }
}

/// The cursor slot of one row: the stage column the listing is drawn in
/// (the [`riff_gui_model::stage_plan_parts`] index) and the row's index in
/// that listing. The flat and album-listing stages are the plan's single
/// column, 0; a browse plan's Tracks column carries its own index.
#[must_use]
pub(crate) fn row_slot(column: usize, index: usize) -> Slot {
    Slot::Stage { column, row: index }
}

/// The shell's traversal slot for a bridge focus request: the bridge
/// publishes a [`riff_gui_bridge::state::FocusRequest`], the shell maps it
/// onto its own [`Slot`]. The payload carries no shell-crate type, so the
/// signal bundle stays free of it.
#[must_use]
pub(crate) fn slot_of_request(request: riff_gui_bridge::state::FocusRequest) -> Slot {
    match request {
        riff_gui_bridge::state::FocusRequest::Stage { column, row } => Slot::Stage { column, row },
        riff_gui_bridge::state::FocusRequest::Sidebar(index) => Slot::Sidebar(index),
    }
}

/// The chrome cursor ring's paint: focused while the arrow cursor names
/// `slot`. The treatment itself lives in the theme crate's [`ring`](riff_gui_theme::ring)
/// module, so a widget paints a focus ring without naming the shell; only
/// this cursor-driven binding needs the shell's own `Focus` and `ChromeSlot`.
pub(crate) fn ring<E: nsh_core::element::Interactive + nsh_core::element::Styled>(
    element: E,
    slot: ChromeSlot,
    focus: Focus,
    palette: Signal<Palette>,
) -> E {
    riff_gui_theme::ring::ring_when(element, move || focus.is(Slot::Chrome(slot)), palette)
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
