//! The title bar: the port of the egui chrome's strip (`ui/chrome.rs`'s
//! `show_titlebar`) — drag region first, then the controls that sit on top
//! of it — with the platform's own bar hidden and its height reserved. The
//! brand sits at the left, the search field on the window's center line,
//! and the keyboard-shortcuts and Settings controls sit at the right end.
//! Settled events live in the toast stack (`shell::toasts`), never in this
//! pinned chrome line.
//!
//! Under `TitleBarStyle::Hidden` the platform draws the system caption
//! buttons inside the `title_bar().right` region (P0 correction 23), and
//! they work — the live answer on Windows — so the shell draws no second
//! set and keeps the reservation as its only gesture toward them.

use nsh_base::input;
use nsh_core::desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes};
use nsh_core::element::desktop::{current_window, title_bar};
use nsh_core::element::{ImageSrc, svg};
use nsh_core::prelude::*;

use riff_backend::app::state::ViewMode;

use crate::APP_NAME;
use crate::bridge::UiModel;
use crate::bridge::state::UiState;
use crate::theme::Palette;
use crate::theme::brand::MARK_SVG;
use crate::theme::icons::{Icon, icon};
use crate::theme::motion::MotionWash;
use crate::theme::tokens;
use crate::theme::type_roles::TypeRole;

use super::{ChromeSlot, actions, ring, tab_ring};

/// The window's chrome: the platform's title bar hidden and reserved at the
/// token height, so the strip below is the only bar and the system's
/// caption buttons land inside the `title_bar().right` region the strip's
/// right flank reserves. The same attribute set carries the design's
/// 800x600 floor: below it the fixed 280 px sidebar, the centered seek row
/// and the settings path rows clip or collapse. Idempotent: the same
/// options every time.
pub fn install_chrome() {
    let mut bar = TitleBarOptions::default();
    bar.style = TitleBarStyle::Hidden;
    bar.height = Some(px(tokens::TITLEBAR_H));
    let mut attributes = WindowAttributes::default();
    attributes.title_bar = Some(bar);
    attributes.min_size = Some(Some(size(px(800.0), px(600.0))));
    current_window().set(attributes);
}

/// The strip: drag region first (the whole bar), then the children that
/// take pointer events over their slice of it. The brand cluster fills the
/// left, the settings flank fills the right, and the search field rides
/// above both on a full-width layer centered on the strip. Centering
/// the field on the strip itself — not on the leftover space between two
/// flanks of unequal minimums — is what keeps it on the window's center
/// line: the caption reservation inflates the right flank, so a field laid
/// out between them drifts left by half that reservation. The platform's
/// window controls are handled by the flanks rather than by the strip's
/// padding — the left inset starts the brand past them, the right inset is
/// the settings flank's own padding, which reserves the caption buttons'
/// width (as the chrome spike proved the widths report) while leaving the
/// strip's padding box symmetric.
pub fn bar(model: Stored<UiModel>, search: &ElementRef, focus: super::Focus) -> impl IntoElement {
    let state = model.with(|m| m.signals());
    let palette = state.palette;
    // The clear control's one-shot focus request: the epoch remount drops
    // the field's focus, so the new input's first layout consumes this and
    // focuses its node. Local to the strip because nothing outside the
    // search pill asks the field for focus.
    let search_refocus = signal(0u64);
    view()
        .relative()
        .h(px(tokens::TITLEBAR_H))
        .flex_row()
        .items_center()
        .window_drag(true)
        .bg(move || palette.get().surface)
        .border_b(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().line)
        .test_id("titlebar")
        .child(left_cluster(palette))
        // The field's own layer takes the whole strip's width, so the pill's
        // center is the strip's center whatever the flanks' minimums are.
        // The layer itself takes no pointer; the field inside it does.
        .child(
            view()
                .absolute()
                .left(px(0.0))
                .right(px(0.0))
                .top(px(0.0))
                .bottom(px(0.0))
                .flex_row()
                .items_center()
                .justify_center()
                .pointer_events(PointerEvents::BoxNone)
                .child(search_field(model, state, search, focus, search_refocus)),
        )
        .child(right_flank(model, state, search, focus))
}

/// The left cluster: the brand, on the left half of the strip. The
/// platform's left inset is this flank's padding, so the wordmark starts
/// where the strip's own padding used to put it.
fn left_cluster(palette: Signal<Palette>) -> impl IntoElement {
    view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_LG))
        .pl(move || title_bar().left + px(tokens::SPACE_LG))
        .pointer_events(PointerEvents::BoxNone)
        .child(brand(palette))
}

/// The right flank: the keyboard-shortcuts and Settings controls at its
/// end, under the centered search layer. Its right padding is the caption
/// buttons' region, the strip's former right inset, and its minimum width
/// is that same region.
/// The field is centered on the strip, so at the 800x600 floor its 280 px
/// pill spans 260..540; the caption region begins at the strip's right edge
/// minus that reservation, far enough past 540 that the field never slides
/// under the platform's buttons.
fn right_flank(
    model: Stored<UiModel>,
    state: UiState,
    search: &ElementRef,
    focus: super::Focus,
) -> impl IntoElement {
    let palette = state.palette;
    view()
        .flex_1()
        .min_w(move || title_bar().right + px(tokens::SPACE_LG))
        .flex_row()
        .items_center()
        .justify_end()
        .gap(px(tokens::SPACE_SM))
        .pr(move || title_bar().right + px(tokens::SPACE_LG))
        .pointer_events(PointerEvents::BoxNone)
        .child(details_toggle(model, state, palette))
        .child(shortcuts_button(model, state, *search, focus, palette))
        .child(tools_button(model, state, *search, focus, palette))
        .child(settings_button(model, state, *search, focus, palette))
}

/// The Details control: the inspector's explicit open and close path while a
/// selection exists. Below the narrow threshold a row press no longer opens
/// the panel, so this control and Ctrl+I are the ways in and out.
fn details_toggle(
    model: Stored<UiModel>,
    state: UiState,
    palette: Signal<Palette>,
) -> impl IntoElement {
    when(
        move || state.selection.get().is_some() || !state.nav.get().browser_path.is_empty(),
        move || {
            let button = view()
                .on_press(move || actions::toggle_inspector(model, state))
                .test_id("details-toggle")
                .label(move || {
                    if state.inspector_open.get() {
                        "Hide details"
                    } else {
                        "Show details"
                    }
                })
                .flex_row()
                .items_center()
                .justify_center()
                .px(px(tokens::SPACE_MD))
                .py(px(tokens::SPACE_SM))
                .rounded(px(tokens::RADIUS_SM))
                .hover_wash()
                .hover(|s| s.bg(move || palette.get().row_hover))
                .child(
                    text("Details")
                        .role_body()
                        .text_color(move || palette.get().ink_2),
                );
            tab_ring(button, palette).into_element()
        },
    )
}

/// The keyboard-shortcuts control: the question-mark glyph immediately
/// left of the Settings gear. It opens the same focus-contained sheet as
/// F1 and `?`, through the chrome action seam so its pointer press and
/// Enter/Space activation cannot drift apart.
fn shortcuts_button(
    model: Stored<UiModel>,
    state: UiState,
    search: ElementRef,
    focus: super::Focus,
    palette: Signal<Palette>,
) -> impl IntoElement {
    let button = view()
        .on_press(move || actions::chrome(model, state, ChromeSlot::Shortcuts, search))
        .test_id("shortcuts-open")
        .label("Keyboard shortcuts")
        .p(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_SM))
        .hover_wash()
        .hover(|s| s.bg(move || palette.get().row_hover))
        .child(icon(Icon::Help, tokens::ICON_CHROME, move || {
            palette.get().ink_2
        }));
    tab_ring(ring(button, ChromeSlot::Shortcuts, focus, palette), palette)
}

/// The Tools control: the wrench immediately left of the Settings gear. It
/// opens the platform's floating popup menu anchored under the control, the
/// one launcher for the Duplicate Tracks view; while that view shows, the
/// glyph takes the same brand-ink active treatment the gear takes for
/// Settings.
fn tools_button(
    model: Stored<UiModel>,
    state: UiState,
    search: ElementRef,
    focus: super::Focus,
    palette: Signal<Palette>,
) -> impl IntoElement {
    let tools = model.with(|m| m.tools);
    let button = view()
        .element_ref(&tools)
        .on_press(move || actions::chrome(model, state, ChromeSlot::Tools, search))
        .test_id("tools-open")
        .label("Tools")
        .accessibility_state(move || AccessibilityState {
            selected: state.duplicate_open.get(),
            ..AccessibilityState::default()
        })
        .p(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_SM))
        .hover_wash()
        .hover(|s| s.bg(move || palette.get().row_hover))
        .child(icon(Icon::Wrench, tokens::ICON_CHROME, move || {
            if state.duplicate_open.get() {
                palette.get().brand_ink
            } else {
                palette.get().ink_2
            }
        }));
    tab_ring(ring(button, ChromeSlot::Tools, focus, palette), palette)
}

/// The Settings control: the gear alone at the bar's right end, the
/// affordance the sidebar footer used to carry. Its glyph takes the brand
/// ink while Settings stands, so the chrome names the open surface even
/// though the bar itself stays pinned.
fn settings_button(
    model: Stored<UiModel>,
    state: UiState,
    search: ElementRef,
    focus: super::Focus,
    palette: Signal<Palette>,
) -> impl IntoElement {
    let button = view()
        .on_press(move || actions::chrome(model, state, ChromeSlot::Settings, search))
        .test_id("settings-open")
        .label("Settings")
        .accessibility_state(move || AccessibilityState {
            selected: state.nav.get().view_mode == ViewMode::Settings
                && !state.duplicate_open.get(),
            ..AccessibilityState::default()
        })
        .p(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_SM))
        .hover_wash()
        .hover(|s| s.bg(move || palette.get().row_hover))
        .child(icon(Icon::Settings, tokens::ICON_CHROME, move || {
            if state.nav.get().view_mode == ViewMode::Settings && !state.duplicate_open.get() {
                palette.get().brand_ink
            } else {
                palette.get().ink_2
            }
        }));
    tab_ring(ring(button, ChromeSlot::Settings, focus, palette), palette)
}

/// The brand cluster: the equalizer mark, then the "riff" wordmark — the
/// egui strip's left cluster, both in the brand orange.
fn brand(palette: Signal<Palette>) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap(px(tokens::WORDMARK_GAP))
        .child(
            svg(ImageSrc::svg_markup(MARK_SVG))
                .w(px(tokens::WORDMARK_MARK_W))
                .h(px(tokens::WORDMARK_MARK_H))
                .test_id("brand-mark"),
        )
        .child(wordmark(palette))
}

/// The wordmark, at the egui strip's 18 px `SemiBold` Inter, in the brand
/// orange.
fn wordmark(palette: Signal<Palette>) -> impl IntoElement {
    text(APP_NAME)
        .role_wordmark()
        .text_color(move || palette.get().brand_ink)
        .test_id("wordmark")
}

/// The global search field — the pill Ctrl+K focuses, now wired to the
/// search flow (N7): a keystroke writes the session's `search_query`
/// through [`crate::screens::library::search::query_input`] (which also
/// retargets an invisible listing), and Escape clears and blurs through the
/// shell's one dispatcher, bound `When::Always` at the root — a native
/// input's own `on_key_down` is dead on every desktop, so the field binds
/// no second Escape.
///
/// The field is keyed on [`UiState::search_epoch`](crate::bridge::state::UiState::search_epoch)
/// inside a `dynamic` that reads it: Escape bumps the epoch, the input is
/// made again with the empty value, and the visible text is genuinely gone
/// — a controlled reset alone cannot promise that for a native field the
/// user edited. The value reads the `search` mirror, so every clear path
/// (Escape, a sidebar press) agrees with what the field shows.
///
/// A muted search glyph marks the pill's left edge; the input's left
/// padding reserves the glyph, its gap and the field's own inset, so typed
/// text never starts under it. The right edge carries the muted `Ctrl+K`
/// hint while the field is empty and unfocused, and swaps in the clear
/// control while a needle stands — the two never show together.
fn search_field(
    model: Stored<UiModel>,
    state: UiState,
    search: &ElementRef,
    focus: super::Focus,
    refocus: Signal<u64>,
) -> impl IntoElement {
    let palette = state.palette;
    let search_ref = *search;
    let epoch = state.search_epoch;
    view()
        .relative()
        .child(dynamic(move || {
            let epoch_value = epoch.get();
            tab_ring(
                ring(
                    input()
                        .key(format!("search-{epoch_value}"))
                        .element_ref(&search_ref)
                        .on_layout(move |_: &Bounds<Points>| {
                            if refocus.get_untracked() != 0 {
                                refocus.set(0);
                                search_ref.focus();
                            }
                        })
                        .value(move || state.search.get())
                        .on_change(move |text: &str| {
                            crate::screens::library::search::query_input(model, text);
                        })
                        .on_focus(move || state.search_focused.set(true))
                        .on_blur(move || state.search_focused.set(false))
                        .placeholder("Search your library…")
                        .test_id("search")
                        .label("Search")
                        .role_body()
                        .w(px(tokens::SIDEBAR_W))
                        .p(px(tokens::SPACE_MD))
                        .pl(px(tokens::SPACE_MD
                            + tokens::ICON_INLINE
                            + tokens::SPACE_SM))
                        .pr(px(tokens::SEARCH_HINT_W))
                        .rounded(px(tokens::RADIUS_FULL))
                        .bg(move || palette.get().surface_2)
                        .text_color(move || palette.get().ink),
                    ChromeSlot::Search,
                    focus,
                    palette,
                ),
                palette,
            )
        }))
        .child(
            view()
                .absolute()
                .left(px(tokens::SPACE_MD))
                .top(px(0.0))
                .bottom(px(0.0))
                .flex_row()
                .items_center()
                .pointer_events(PointerEvents::BoxNone)
                .test_id("search-glyph")
                .child(icon(Icon::Search, tokens::ICON_INLINE, move || {
                    palette.get().ink_3
                })),
        )
        .child(
            view()
                .absolute()
                .right(px(tokens::SPACE_MD))
                .top(px(0.0))
                .bottom(px(0.0))
                .flex_row()
                .items_center()
                .pointer_events(PointerEvents::BoxNone)
                .child(dynamic(move || {
                    if state.search.get().is_empty() {
                        let show = !state.search_focused.get();
                        when(show, move || {
                            text("Ctrl+K")
                                .role_label()
                                .text_color(move || palette.get().ink_3)
                                .test_id("search-hint")
                                .into_element()
                        })
                        .otherwise(move || view().into_element())
                        .into_element()
                    } else {
                        clear_search(model, state, search_ref, palette, refocus).into_element()
                    }
                })),
        )
}

/// The clear control the pill shows while it carries a needle: a small
/// close at the right edge. The write is the Escape path's own
/// (`search::escape` clears the session query and the mirror, which
/// restores the full listing), then the epoch bump remounts the native
/// field empty and the refocus request gives the new input its keyboard
/// focus back — the remount is what a controlled reset cannot promise, and
/// the refocus is what keeps the field ready for the next needle. A native
/// Tab stop with the same ring as every chrome control.
fn clear_search(
    model: Stored<UiModel>,
    state: UiState,
    search: ElementRef,
    palette: Signal<Palette>,
    refocus: Signal<u64>,
) -> impl IntoElement {
    let button = view()
        .on_press(move || {
            crate::screens::library::search::escape(model, search);
            state.search_focused.set(false);
            state
                .search_epoch
                .update(|epoch| *epoch = epoch.wrapping_add(1));
            refocus.update(|request| *request = request.wrapping_add(1));
        })
        .test_id("search-clear")
        .label("Clear search")
        .flex_shrink_0()
        .p(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_XS))
        .hover_wash()
        .hover(|s| s.bg(move || palette.get().row_hover))
        .child(icon(Icon::Close, tokens::ICON_INLINE, move || {
            palette.get().ink_3
        }));
    tab_ring(button, palette)
}
