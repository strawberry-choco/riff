//! The component library's nsh half: the presentation composites the screens
//! share (the plan's `src/components/*`). They read the bridge's signal
//! handles and the stored model's View halves, and name no screen.

pub mod button;
pub mod cover;
pub mod empty_state;
pub mod loading;
pub mod sort_header;
pub mod time;
pub mod track_row;

/// The shared surface every dropdown and the calendar float on: a filled,
/// bordered, rounded panel, so a popup reads as a layer above the page
/// instead of blending into it. `popover` and `border` are the theme's own
/// tokens (`theme.json`), and `bg-popover` is what paints the fill.
pub const POPUP_CLASS: &str = "bg-popover border border-border rounded-lg shadow-lg p-1";
/// The list's own inset, inside the popup's padding.
pub const POPUP_LIST_CLASS: &str = "p-1";
