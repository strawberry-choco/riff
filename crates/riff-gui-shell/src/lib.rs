#![forbid(unsafe_code)]
//! The app shell: the port of the egui frontend's chrome — `ui/frame.rs`'s
//! layout, `ui/chrome.rs`'s titlebar, `ui/sidebar.rs`'s nav panel and
//! `ui/playerbar.rs`'s control bar — onto the nsh element tree. Every color
//! reads the palette signal and every dimension the token store (ADR 0004);
//! the transport intents dispatch through the model's `rt.ui_transport` and
//! write no signal (the pump is the one writer).
//!
//! The shell names no View surface: the composition (`riff_gui`) owns which
//! View surface fills the Stage, the Escape chain's View layers, the row
//! activation dispatch and the tab-activation choreography, and hands the
//! shell one [`Surfaces`] value at mount. The shell owns the chrome, the
//! traversal, the focus-request mapping and the window-frame loop; the View
//! surfaces and the app crate consume it.

#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        reason = "tests assert by unwrap/expect/panic"
    )
)]
#![allow(
    clippy::large_types_passed_by_value,
    reason = "UiState is a Copy bundle of signal handles, not data; a reference would outlive every closure that renders from it"
)]

pub mod actions;
pub mod focus;
pub mod layout;
pub mod license_sheet;
pub mod player_bar;
pub mod sheet;
pub(crate) mod sheet_seam;
pub mod sidebar;
pub mod surfaces;
pub mod title_bar;
pub mod toasts;
pub mod tool_tabs;
pub mod tree;

pub use focus::{ChromeSlot, Dir, Shape, Slot, chrome_slots, normalize, step};
pub use layout::install;
pub use surfaces::{QueueRefs, StageOccupant, StageRefs, Surfaces};
pub use tree::{FolderOpen, FolderRow, FolderTree, TreeStep, reveal_folder_row, tree_step};

use nsh_core::prelude::*;

use riff_gui_theme::Palette;

/// The window title, and the name `nsh.json` carries. A scaffold test keeps
/// the two equal.
pub const APP_NAME: &str = "riff";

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
    pub fn on(focus: Signal<Option<Slot>>) -> Self {
        Self(Some(focus))
    }

    /// A surface outside the traversal. Its ring is a constant `false`, so no
    /// caller has to fabricate a signal that never fires.
    pub const OFF: Self = Self(None);

    /// Whether the traversal stands on `slot`. Reads the signal, so a call
    /// inside a render binding subscribes it (P0 correction 21).
    #[must_use]
    pub fn is(self, slot: Slot) -> bool {
        self.0.is_some_and(|focus| focus.get() == Some(slot))
    }

    /// The slot the traversal stands on, if any. A screen's reveal effect
    /// reads it (subscribing the effect) and scrolls only its own column.
    #[must_use]
    pub fn slot(self) -> Option<Slot> {
        self.0.and_then(|focus| focus.get())
    }

    /// Move the traversal cursor. A pointer press on a row writes the slot
    /// it lands on, so the click and the arrow keys share one selection.
    pub fn set(self, slot: Slot) {
        if let Some(focus) = self.0 {
            focus.set(Some(slot));
        }
    }

    /// The focus predicate the bridge's row builder takes as data: whether
    /// the traversal stands on the row at `index` of the listing drawn in
    /// `column`. The shell maps the `(column, index)` pair onto its own
    /// [`Slot`], so the row builder never names the shell's focus type.
    #[must_use]
    pub fn row_focus(self, column: usize) -> riff_gui_bridge::rows::RowFocus {
        std::sync::Arc::new(move |index| self.is(row_slot(column, index)))
    }
}

/// The cursor slot of one row: the stage column the listing is drawn in
/// (the [`riff_gui_model::stage_plan_parts`] index) and the row's index in
/// that listing. The flat and album-listing stages are the plan's single
/// column, 0; a browse plan's Tracks column carries its own index.
#[must_use]
pub fn row_slot(column: usize, index: usize) -> Slot {
    Slot::Stage { column, row: index }
}

/// The shell's traversal slot for a bridge focus request: the bridge
/// publishes a [`riff_gui_bridge::state::FocusRequest`], the shell maps it
/// onto its own [`Slot`]. The payload carries no shell-crate type, so the
/// signal bundle stays free of it.
#[must_use]
pub fn slot_of_request(request: riff_gui_bridge::state::FocusRequest) -> Slot {
    match request {
        riff_gui_bridge::state::FocusRequest::Stage { column, row } => Slot::Stage { column, row },
        riff_gui_bridge::state::FocusRequest::Sidebar(index) => Slot::Sidebar(index),
    }
}

/// The chrome cursor ring's paint: focused while the arrow cursor names
/// `slot`. The treatment itself lives in the theme crate's [`ring`](riff_gui_theme::ring)
/// module, so a widget paints a focus ring without naming the shell; only
/// this cursor-driven binding needs the shell's own `Focus` and `ChromeSlot`.
pub fn ring<E: nsh_core::element::Interactive + nsh_core::element::Styled>(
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
pub fn scroll_row_into_view(list: ElementRef, row: usize) {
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
pub fn reveal_focused_row(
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
