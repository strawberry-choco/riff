//! The riff token scale on nsh, ported verbatim from the egui design
//! system's store (`crates/riff-gui-theme/src/theme.rs`): the type scale,
//! the radius scale, the spacing scale, the motion durations, the chrome
//! dimensions, and the menu/window shadows.
//!
//! The four type sizes are also nsh's own named scale values
//! (`text-xs` 12, `text-sm` 14, `text-xl` 20, `text-3xl` 30), because both
//! scales are lifted from the same Tailwind steps — a view may ride nsh's
//! named classes and stay on riff's scale. Everything else is applied
//! through the numeric style setters (`text_size(px(…))`,
//! `rounded(px(…))`), so the values here are the design's, not the
//! framework's.

use nsh_core::BoxShadow;
use nsh_core::Color;
use nsh_core::geometry::Points;

// --- Type scale (the four text steps, plus the logotype) --------------------
//
// Sized from the mockup pages' Tailwind usage: xs and sm carry nearly all
// UI text, xl heads sections, 3xl is the Now Playing title. Views apply
// these through the role setters in [`super::type_roles`], never by naming
// a size; the text-* classes remain nsh's own names for the same values.
// The 18 px logotype is the one size outside the four steps: it is the
// wordmark alone (the DESIGN.md `title` role), sized to sit beside an
// 18 x 20 mark.

/// The 12 px text step (nsh `text-xs`): muted labels, meta lines.
pub const TEXT_XS: f32 = 12.0;
/// The 14 px text step (nsh `text-sm`): the workhorse body and buttons.
pub const TEXT_SM: f32 = 14.0;
/// The 20 px text step (nsh `text-xl`): screen and panel titles.
pub const TEXT_XL: f32 = 20.0;
/// The 30 px text step (nsh `text-3xl`): the Now Playing title.
pub const TEXT_3XL: f32 = 30.0;
/// The logotype's size — 18 px, the `riff` wordmark only.
pub const LOGOTYPE_SIZE: f32 = 18.0;

// --- Icon scale -------------------------------------------------------------
//
// The glyph sizes a Lucide source is drawn at. The source's own
// `viewBox 0 0 24 24` is the base; a role names where each size belongs.

/// The glyph beside a label inside one control — the sort indicator: 12 px.
pub const ICON_MICRO: f32 = 12.0;
/// The glyph inside a nav row, icon button or empty state: 16 px.
pub const ICON_INLINE: f32 = 16.0;
/// The glyph inside the primary play/pause circle: 18 px.
pub const ICON_PRIMARY: f32 = 18.0;
/// The glyph of a chrome or page mark: the Lucide source size, 24 px.
pub const ICON_CHROME: f32 = 24.0;

// --- Radius scale (`--riff-radius-*`) -----------------------------------------
//
// Lifted two px per step off the extracted mockup scale: at 12 px type the
// extra softness is what makes a 24 px-tall control read as a control.

/// `--riff-radius-xs` — 3 px: hairline-affordance corners.
pub const RADIUS_XS: f32 = 3.0;
/// `--riff-radius-sm` — 6 px: small controls (buttons, inputs).
pub const RADIUS_SM: f32 = 6.0;
/// `--riff-radius-md` — 10 px: cards, menus, popovers.
pub const RADIUS_MD: f32 = 10.0;
/// `--riff-radius-xl` — 18 px: hero surfaces such as the Now Playing cover.
pub const RADIUS_XL: f32 = 18.0;
/// `--riff-radius-full` — 999 px: pills and circular elements.
pub const RADIUS_FULL: f32 = 999.0;

// --- Spacing scale -------------------------------------------------------------
//
// The gaps view code leaves between items. The four inner steps are values
// the app already used before the scale was declared; the two outer steps
// are the settings page's density, where a card owns its own border and
// padding rather than sharing the row plane with the window.

/// 4 px — the tightest gap: a glyph beside its label inside one control.
pub const SPACE_XS: f32 = 4.0;
/// 6 px — a thumbnail beside its text in a list row.
pub const SPACE_SM: f32 = 6.0;
/// 8 px — the default gap between sibling controls in a row.
pub const SPACE_MD: f32 = 8.0;
/// 12 px — the gap at a boundary between grouped regions (Properties pane
/// sections).
pub const SPACE_LG: f32 = 12.0;
/// 16 px — a settings card's inner padding, and the gutter between a
/// setting's label and its control.
pub const SPACE_XL: f32 = 16.0;
/// 24 px — the settings page's gutter and the gap between its cards, one
/// step wider than [`SPACE_LG`] because each card already owns a border.
pub const SPACE_XXL: f32 = 24.0;

// --- Motion --------------------------------------------------------------------
//
// Durations, in milliseconds — the unit nsh's `.duration(ms)` reads, so a
// token needs no conversion at the call site. Motion is family-invariant
// (four motion token sets would be four things to keep coherent for no
// gain), so these are flat consts, not [`Palette`] slots.

/// The hover duration, in milliseconds: a riff-authored hover wash's
/// transition length — a little over half the default, because a hover wash
/// is the one tween the user is looking at when it runs.
pub const MOTION_HOVER_MS: f32 = 100.0;
/// The routine state change, in milliseconds: a color settling between
/// states (the playing title handing the lamp over) and a switch's track
/// and knob.
pub const MOTION_DEFAULT_MS: f32 = 180.0;
/// The toast card's arrival: 120 ms fade plus a rise.
pub const MOTION_ENTRANCE_MS: f32 = 120.0;
/// The floating layer's arrival, in milliseconds: the queue panel rising
/// off the player bar it belongs to, the one layered surface riff moves.
pub const MOTION_LAYER_MS: f32 = 200.0;
/// A floating layer's rise on arrival, in points: small enough to read as
/// the panel leaving the edge, not as a slide across the room.
pub const MOTION_RISE: f32 = 6.0;
/// The one motion curve, as a CSS cubic Bézier: decelerate into the resting
/// place, never overshoot. The style transitions read the four numbers; the
/// authored entrances read [`MOTION_DECELERATE`], the same curve as an
/// animation [`Easing`](nsh_core::animation::Easing).
pub const MOTION_EASE: [f32; 4] = [0.16, 1.0, 0.3, 1.0];
/// [`MOTION_EASE`] as the animation engine's easing value.
pub const MOTION_DECELERATE: nsh_core::animation::Easing = nsh_core::animation::Easing::Bezier(
    MOTION_EASE[0],
    MOTION_EASE[1],
    MOTION_EASE[2],
    MOTION_EASE[3],
);
/// The reduced-motion duration, in milliseconds: `0.0`, the value every
/// motion token collapses to when the Reduce Motion preference is on.
/// Reduce Motion is a flag, not a color — a separate axis, never a
/// `Palette` slot.
pub const MOTION_REDUCED_MS: f32 = 0.0;

// --- Chrome dimensions (`--riff-titlebar-h`, `--riff-sidebar-w`,
// `--riff-playerbar-h`) ---------------------------------------------------------

/// `--riff-titlebar-h` — 56 px top bar.
pub const TITLEBAR_H: f32 = 56.0;
/// The titlebar brand mark's box: the egui strip's 18 x 20 equalizer glyph.
pub const WORDMARK_MARK_W: f32 = 18.0;
pub const WORDMARK_MARK_H: f32 = 20.0;
/// The gap between the mark and the "riff" text: the egui strip's 16 px.
pub const WORDMARK_GAP: f32 = 16.0;
/// `--riff-sidebar-w` — 280 px sidebar, now the left tool pane's width.
pub const SIDEBAR_W: f32 = 280.0;
/// `--riff-tool-rail-w` — 40 px left tool rail.
pub const TOOL_RAIL_W: f32 = 40.0;
/// The rail tab's width: 32 px inside the 40 px rail (a 4 px side inset).
pub const TOOL_TAB_W: f32 = 32.0;
/// The preferred vertical padding inside a rail tab, top and bottom: 8 px.
/// The left rail compacts toward [`TOOL_TAB_PAD_MIN_Y`] only when the
/// 800×600 floor needs the room.
pub const TOOL_TAB_PAD_Y: f32 = 8.0;
/// The tightest vertical padding inside a rail tab, top and bottom: 4 px,
/// used when all five titled tabs must fit the 800×600 floor.
pub const TOOL_TAB_PAD_MIN_Y: f32 = 4.0;
/// The gap between tabs in a rail: 2 px.
pub const TOOL_TAB_GAP: f32 = 2.0;
/// The vertical padding inside a tool rail, top and bottom: 4 px.
pub const TOOL_RAIL_PAD_Y: f32 = 4.0;
/// The gap between a rail tab's icon and its rotated label: 4 px — one
/// space at 12 px, so the title never touches its glyph.
pub const TOOL_TAB_ICON_GAP: f32 = 4.0;
/// Left-rail tab label rotation: 90° counter-clockwise (`-90.0`), so
/// the title reads bottom-to-top.
pub const TOOL_TAB_LABEL_LEFT_ROTATION_DEG: f32 = -90.0;
/// Right-rail tab label rotation: 180° further than the left, so the
/// right rail mirrors the left and its title reads top-to-bottom.
pub const TOOL_TAB_LABEL_RIGHT_ROTATION_DEG: f32 = TOOL_TAB_LABEL_LEFT_ROTATION_DEG + 180.0;
/// The left rail's pointer drag slop: movement past this many points claims
/// the gesture as a tab reorder; a shorter press stays a click.
pub const TOOL_DRAG_SLOP: f32 = 4.0;
/// The rail insertion mark's height: a 2 px amber bar at the computed gap.
pub const TOOL_INSERT_MARK_H: f32 = 2.0;
/// The insertion mark's horizontal inset from the rail's edges: 4 px, so
/// the 2 px bar spans the same 32 px as a tab.
pub const TOOL_INSERT_INSET: f32 = 4.0;
/// The search pill's reserved shortcut-hint width: enough for `Ctrl+K` at
/// the label role plus the pill's inner padding, so the hint never sits over
/// a typed query.
pub const SEARCH_HINT_W: f32 = 52.0;
/// Preferred width of an entity list column in the elastic column stage:
/// every non-last list column keeps this width while the window allows it.
pub const COLUMN_WIDTH: f32 = 280.0;
/// A smart-list form well's width: the text and Library-value wells at
/// 200 px; a numeric well is half of it and a duration well a third, so the
/// form's three duration wells sit beside each other.
pub const EDITOR_WELL_W: f32 = 200.0;
/// The smart-list editor's name field: 480 px, wide enough for a real name
/// without spanning the whole form.
pub const EDITOR_NAME_W: f32 = 480.0;
/// Width of the Properties pane (the former selection panel).
pub const INSPECTOR_WIDTH: f32 = 300.0;
/// The Properties cover's edge: 160 px, so the title and facts stay above
/// the fold instead of starting under a 275 px picture.
pub const INSPECTOR_COVER: f32 = 160.0;
/// The enlarged cover popup's card: the 512 px cover inside the modal body's
/// 16 px inset.
pub const COVER_POPUP_W: f32 = 560.0;
/// The enlarged cover popup's card height: the header, the body inset and
/// the 512 px square image fit without scrolling.
pub const COVER_POPUP_H: f32 = 620.0;
/// The enlarged cover image's width: the hero cover box, laid out at its
/// natural aspect ratio inside the card.
pub const COVER_POPUP_IMAGE: f32 = 512.0;
/// The Properties header's close target: 24 px square — the header's own
/// control box, around an [`ICON_INLINE`] glyph.
pub const INSPECTOR_CLOSE: f32 = 24.0;
/// The Properties header's height: the 24 px close target plus the header's
/// vertical padding, held steady across readout, editor and placeholder.
pub const PROPERTIES_HEADER_H: f32 = INSPECTOR_CLOSE + 2.0 * SPACE_MD;
/// The widest a tooltip's bubble grows before its text wraps: 220 px, a
/// gloss measured against Properties' 300 px pane rather than the
/// window, so a bubble never outgrows the surface that raised it.
pub const TOOLTIP_MAX_W: f32 = 220.0;
/// The widest an empty state's title or hint wraps: 360 px, so a first-run
/// sentence stays a signpost rather than a paragraph across the stage.
pub const EMPTY_TEXT_MAX_W: f32 = 360.0;
// --- Fidelity pane -----------------------------------------------------------

/// Height of the spectrogram's still image box: the 1024 x 256 grid scales
/// to the pane's inner width at this height instead of widening the frame.
pub const FIDELITY_SPECTROGRAM_H: f32 = 128.0;
/// Width of the spectrogram's frequency-axis column on the left.
pub const FIDELITY_AXIS_W: f32 = 48.0;
/// Height of the spectrogram's level legend bar.
pub const FIDELITY_LEGEND_H: f32 = 8.0;
/// Height of the loudness distribution's 120-bar field.
pub const FIDELITY_HISTOGRAM_H: f32 = 64.0;
/// Gap between adjacent loudness-distribution bars.
pub const FIDELITY_HISTOGRAM_GAP: f32 = 1.0;
/// The Fidelity finding marker's dot diameter: 4 px.
pub const FIDELITY_RAIL_DOT_D: f32 = 4.0;
/// The enlarged spectrogram popup's card: wide enough for the 1024 x 256
/// grid near 1:1 beside its frequency axis, inside the 1200 px default
/// window with the modal's own padding around the card.
pub const FIDELITY_SPECTROGRAM_POPUP_W: f32 = 1080.0;
/// The enlarged spectrogram popup's card height: the header, the image box
/// and the axis and legend rows fit without scrolling.
pub const FIDELITY_SPECTROGRAM_POPUP_H: f32 = 500.0;
/// Height of the enlarged spectrogram's image box: taller than the pane's
/// 128 px chart so the same grid reads at a glance.
pub const FIDELITY_SPECTROGRAM_POPUP_IMAGE_H: f32 = 300.0;

/// Height of a track-listing row, and the row estimate the virtual list
/// lays unmeasured rows out with (the plan's N6 line).
pub const ROW_H: f32 = 44.0;
/// `--riff-header-h` — 28 px: the strip above a listing that carries its
/// sort control. The egui browser column's `HEADER_H`, carried over: tall
/// enough for a 12 px label in its own 6 px-radius press target, short
/// enough that it reads as a header rather than a second row.
pub const HEADER_H: f32 = 28.0;
/// The leading cover tile in a track-listing row: the egui store's
/// `ROW_H - 8` square, carried over.
pub const ROW_COVER: f32 = 32.0;
/// Width of the favorite cell at a track row's leading edge, before the
/// cover tile (the egui row's heart cell). The cell keeps the heart's 24 px
/// column; with the row's full height it is the favorite's press target
/// (24 x 44, above the 24 x 24 pointer floor) with the 16 px heart glyph
/// centred inside it.
pub const FAVORITE_COL_W: f32 = 24.0;
/// The weight each text column takes when the listing has room: title the
/// scanning anchor at 2.2, artist 1.2, album 1.0 — deliberately not equal,
/// so a 400-track listing reads down its titles. One array shared by the
/// row and its header, in draw order, so the columns stay aligned by
/// construction.
pub const COLUMN_GROW: [f32; 3] = [2.2, 1.2, 1.0];
/// The settings page's reading measure: the content column's cap, so a
/// label and its control never sit 1300 px apart at a wide window.
pub const SETTINGS_PAGE_MAX_W: f32 = 760.0;
/// Width of a track row's sequence cell — the track number an album's own
/// listing leads with, the position a playlist's does. Three 12 px tabular
/// digits fit with the right edge held, so 9 and 10 line up.
pub const ROW_NUMBER_W: f32 = 24.0;
/// Width of a track row's duration and the header's Time label above it:
/// one box for both, so the digits and the column's name share a right
/// edge. Five 12 px tabular glyphs fit, the widest a `m:ss` length reaches.
pub const ROW_DURATION_W: f32 = 44.0;
/// Width of a duplicate row's format cell: three upper-case glyphs fit
/// comfortably at the row's 12 px label role.
pub const ROW_FORMAT_W: f32 = 44.0;
/// Width of the playing marker's column in a track row: held open in every
/// row so a playing track never narrows its own text cells (and the header
/// can name Time over the durations' fixed edge).
pub const ROW_MARK_W: f32 = 16.0;
/// The music glyph inside a placeholder well: the egui tile's glyph is
/// drawn at half the tile, carried over.
pub const PLACEHOLDER_GLYPH: f32 = 16.0;
/// `--riff-playerbar-h` — 88 px bottom player bar.
pub const PLAYERBAR_H: f32 = 88.0;
/// The Now Playing hero cover's edge.
pub const HERO_COVER: f32 = 320.0;
/// The Now Playing seek row's width (the hero plus its readouts' room).
pub const NOW_PLAYING_SEEK_W: f32 = 440.0;
/// The Up Next panel above the player bar: its width and height.
pub const QUEUE_PANEL_W: f32 = 360.0;
pub const QUEUE_PANEL_H: f32 = 280.0;
/// The toast stack: card width, gap between cards, and the stack's cap.
pub const TOAST_W: f32 = 320.0;
pub const TOAST_GAP: f32 = 8.0;
pub const TOAST_MAX: usize = 3;
/// The body's four-line clamp.
pub const TOAST_BODY_LINES: u32 = 4;
/// The dismiss control's square press target, and the lift that clears the
/// open Up Next panel ([`QUEUE_PANEL_H`] plus [`SPACE_MD`]).
pub const TOAST_DISMISS: f32 = 32.0;
pub const TOAST_LIFT: f32 = QUEUE_PANEL_H + SPACE_MD;
/// A queue row's position/current readout cell: wide enough for `"NOW"` or
/// a two-digit index, held open so a double-digit position never narrows
/// the title cell.
pub const QUEUE_POSITION_W: f32 = 28.0;
/// The Now Playing screen's Up Next column cap, the egui stage's 480 px.
pub const UP_NEXT_MAX_W: f32 = 480.0;
/// The settings switch's box: a pill wide enough to carry a knob and show
/// both states at once, and tall enough to be a comfortable press target.
pub const SWITCH_W: f32 = 32.0;
pub const SWITCH_H: f32 = 18.0;
/// The floor a pointer target's invisible hit area keeps: the switch's
/// 32 x 18 track is smaller than this in both directions, so its hit slop
/// widens the press target without moving the drawn pill.
pub const POINTER_TARGET_MIN: f32 = 44.0;
/// The switch's knob: the track's inner height once its inset is subtracted.
pub const SWITCH_KNOB: f32 = 14.0;
/// The gap between the switch's track edge and its knob.
pub const SWITCH_INSET: f32 = 2.0;
/// The switch knob's travel: the track's content width minus the knob, the
/// distance the knob crosses between its off and on seats (12 px).
pub const SWITCH_TRAVEL: f32 = SWITCH_W - 2.0 * (SWITCH_INSET + BORDER_HAIRLINE) - SWITCH_KNOB;
/// The settings radio's box, and the dot it carries when selected.
pub const RADIO_D: f32 = 16.0;
pub const RADIO_DOT: f32 = 8.0;

/// The 1 px hairline border: the width every separator, panel edge and
/// focus ring paints at. The egui shell spoke this width as a bare `1.0`
/// at each call site; it is a token here so the shell's hairlines move
/// together.
pub const BORDER_HAIRLINE: f32 = 1.0;

/// The shell's neutral keyboard-focus anchor: one transparent point, just
/// large enough that the layout counts it as shown, so an arrow step can
/// leave the platform's focus there without moving anything. It stays a
/// real Tab stop, reserving the ring like every other stop.
pub const FOCUS_ANCHOR: f32 = 1.0;

// --- Player bar (`geometry::playerbar` and `geometry::seek`) ------------------
//
// The 88 px strip's inner geometry, carried over from the egui store's
// `geometry::playerbar` and `geometry::seek` so the bar's two rows and its
// five-zone cluster keep the proportions the port lost.

/// The bar's side inset, the egui bar's 16 px.
pub const PLAYERBAR_INSET_X: f32 = 16.0;
/// The bar's vertical inset at the full 88 px height, which leaves the 64 px
/// inner band: a 32 px seek row over a 40 px transport row.
pub const PLAYERBAR_INSET_Y: f32 = 12.0;
/// The now-playing cover square (`size-14`): exactly 56 x 56.
pub const PLAYERBAR_COVER: f32 = 56.0;
/// The gap between the cover and the title column.
pub const PLAYERBAR_COVER_GAP: f32 = 12.0;
/// The gap between the title line and the artist-album line.
pub const PLAYERBAR_LINE_GAP: f32 = 2.0;
/// The widest the now-playing zone grows before the center column takes the
/// remaining width.
pub const PLAYERBAR_NOW_PLAYING_W: f32 = 250.0;
/// The primary play/pause circle's diameter.
pub const PLAYERBAR_PLAY_BTN: f32 = 40.0;
/// The primary play circle's pressed scale: enough to read as a press,
/// small enough that the 40 px control never looks like it shrank.
pub const PLAY_PRESS_SCALE: f32 = 0.94;
/// The circular ghost transport and toggle button diameter.
pub const PLAYERBAR_GHOST_BTN: f32 = 32.0;
/// The volume slider track's width.
pub const PLAYERBAR_VOLUME_W: f32 = 90.0;
/// The volume slider's permanent thumb diameter.
pub const PLAYERBAR_VOLUME_THUMB: f32 = 10.0;
/// The smallest center column the bar protects: the transport row plus room
/// for a usable seek row and its two time readouts.
pub const PLAYERBAR_CENTER_MIN_W: f32 = 152.0;
/// The horizontal gap between the three bar zones (now-playing, center,
/// cluster).
pub const PLAYERBAR_CENTER_GAP: f32 = 20.0;
/// The seek row's hit band: the top 32 px of the inner 64, with the 4 px
/// rail centered in it.
pub const PLAYERBAR_SEEK_ROW_H: f32 = 32.0;
/// The gap between previous, play, next and the advanced-only stop.
pub const PLAYERBAR_TRANSPORT_GAP: f32 = 12.0;
/// The gap between the queue toggle and the mute toggle.
pub const PLAYERBAR_CLUSTER_GAP: f32 = 14.0;
/// The gap between the volume slider and the expand toggle at the bar's
/// right edge.
pub const PLAYERBAR_CLUSTER_EDGE_GAP: f32 = 16.0;
/// The hover ring around the primary play/pause circle.
pub const PLAYERBAR_HOVER_RING: f32 = 1.5;

/// The seek and volume tracks' rail thickness.
pub const SEEK_TRACK_H: f32 = 4.0;
/// The seek surface's grab thumb diameter, shown while the pointer is on
/// the bar; the volume surface's standing thumb is
/// [`PLAYERBAR_VOLUME_THUMB`].
pub const SEEK_THUMB: f32 = 12.0;
/// Horizontal room reserved at each end of the seek row for the monospace
/// time readouts.
pub const SEEK_TIME_LABEL_W: f32 = 44.0;

// --- Elevation (`--riff-shadow-*`) ---------------------------------------------
//
// The source speaks elevation in Tailwind box-shadows — a soft,
// near-vertical drop under popovers and floating chrome — and nsh reads the
// same language natively ([`BoxShadow`]), so the four egui shadows port one
// for one. The alphas are family-dependent only because a light canvas
// needs far less ink for the same perceived depth.

/// Menus, popovers and tooltips on the dark family: a tight vertical drop,
/// the mockup's `shadow-lg` read over `--riff-surface`.
pub const SHADOW_MENU_DARK: BoxShadow = BoxShadow {
    offset_x: Points(0.0),
    offset_y: Points(8.0),
    blur: Points(20.0),
    spread: Points(0.0),
    color: Color(0x0000_0073), // black at 115/255
    inset: false,
};

/// Menus, popovers and tooltips on the light family: the same geometry at
/// the lower coverage a bright canvas needs.
pub const SHADOW_MENU_LIGHT: BoxShadow = BoxShadow {
    offset_x: Points(0.0),
    offset_y: Points(8.0),
    blur: Points(20.0),
    spread: Points(0.0),
    color: Color(0x0000_002d), // black at 45/255
    inset: false,
};

/// Floating windows on the dark family: the menu drop, one step larger.
pub const SHADOW_WINDOW_DARK: BoxShadow = BoxShadow {
    offset_x: Points(0.0),
    offset_y: Points(12.0),
    blur: Points(28.0),
    spread: Points(0.0),
    color: Color(0x0000_0078), // black at 120/255
    inset: false,
};

/// Floating windows on the light family: the same drop at light coverage.
pub const SHADOW_WINDOW_LIGHT: BoxShadow = BoxShadow {
    offset_x: Points(0.0),
    offset_y: Points(12.0),
    blur: Points(28.0),
    spread: Points(0.0),
    color: Color(0x0000_0032), // black at 50/255
    inset: false,
};

// --- Shortcut sheet (ticket 10) ---------------------------------------------

/// The shortcut sheet's card: wide enough for a key column and a full
/// sentence, narrow enough to read as one reference.
pub const SHORTCUT_SHEET_W: f32 = 620.0;
/// The card's height cap; the body scrolls past it so a long reference
/// never outgrows the window.
pub const SHORTCUT_SHEET_MAX_H: f32 = 540.0;
/// The sheet row's key column, held open so every action starts on one
/// line.
pub const SHORTCUT_KEY_W: f32 = 128.0;
