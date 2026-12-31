//! The presentation helpers the View surfaces share: the stage frame and its
//! single-listing shell, and the count formatter the Flagged Tracks coverage
//! line and the Duplicate Tracks pane both render.
//!
//! A surface that needs one of these names this module rather than another
//! surface's internals — the cross-surface edge stays a shared presentation
//! module, not a dependency between two surfaces.

use nsh_core::prelude::*;

use riff_gui_theme::tokens;

/// The shared surface every dropdown and the calendar float on: a filled,
/// bordered, rounded panel, so a popup reads as a layer above the page
/// instead of blending into it. `popover` and `border` are the theme's own
/// tokens (`theme.json`), and `bg-popover` is what paints the fill.
pub const POPUP_CLASS: &str = "bg-popover border border-border rounded-lg shadow-lg p-1";
/// The list's own inset, inside the popup's padding.
pub const POPUP_LIST_CLASS: &str = "p-1";

/// The single-list stage's shell: the listing only — the flat stage's shape,
/// the Folders stage's and the smart-list stages'. The browse sections
/// compose their own columns in [`crate::library::browse::stage`].
#[must_use]
pub fn stage_shell(
    palette: Signal<riff_gui_theme::Palette>,
    listing: impl IntoElement,
) -> impl IntoElement {
    stage_shell_with_header(palette, None, listing)
}

/// The same shell with a header strip above the listing: the track stages
/// pass their sort bar here, so the control sits on the listing's own 12 px
/// gutter rather than inside the virtual list it heads.
#[must_use]
pub fn stage_shell_with_header(
    palette: Signal<riff_gui_theme::Palette>,
    header: Option<AnyElement>,
    listing: impl IntoElement,
) -> impl IntoElement {
    let column = view().flex_1().flex_col().p(px(tokens::SPACE_LG));
    let column = match header {
        Some(header) => column.child(header),
        None => column,
    };
    stage_frame(palette, "library-stage", column.child(listing))
}

/// The stage frame: the stage content alone. The Properties pane is shell
/// chrome mounted beside the stage, on every screen, not owned by a stage.
#[must_use]
pub fn stage_frame(
    palette: Signal<riff_gui_theme::Palette>,
    test_id: &'static str,
    listing: impl IntoElement,
) -> impl IntoElement {
    view()
        .flex_1()
        .flex_row()
        .test_id(test_id)
        .bg(move || palette.get().surface_row)
        .child(listing)
}

/// Group a count's digits in thousands with commas.
#[must_use]
pub fn format_count(value: usize) -> String {
    let digits = value.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (len - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}
