//! The title bar: the port of the egui chrome's strip (`ui/chrome.rs`'s
//! `show_titlebar`) — drag region first, then the controls that sit on top
//! of it — with the platform's own bar hidden and its height reserved. The
//! brand sits at the left, the search field on the window's center line,
//! the status line fills the cluster between them, and the Settings
//! control sits at the right end; the status slot is the titlebar feedback
//! the egui app's `FeedbackBoard` filled, fed here from the notices
//! signal's newest entry.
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
/// right flank reserves. Idempotent: the same options every time.
pub fn install_chrome() {
    let mut bar = TitleBarOptions::default();
    bar.style = TitleBarStyle::Hidden;
    bar.height = Some(px(tokens::TITLEBAR_H));
    let mut attributes = WindowAttributes::default();
    attributes.title_bar = Some(bar);
    current_window().set(attributes);
}

/// The strip: drag region first (the whole bar), then the children that
/// take pointer events over their slice of it. Its three slots are the
/// brand-and-status cluster, the search field, and the settings flank
/// mirroring the first: the two flanks split every leftover width equally,
/// so the field between them sits on the window's center line. The
/// platform's window controls are handled by the flanks rather than by the
/// strip's padding — the left inset starts the brand past them, the right
/// inset is the settings flank's own padding, which reserves the caption
/// buttons' width (as the chrome spike proved the widths report) while
/// leaving the strip's padding box symmetric, which is what keeps the
/// center true.
pub fn bar(
    model: Stored<UiModel>,
    state: UiState,
    search: &ElementRef,
    focus: super::Focus,
) -> impl IntoElement {
    let palette = state.palette;
    view()
        .h(px(tokens::TITLEBAR_H))
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_LG))
        .window_drag(true)
        .bg(move || palette.get().surface)
        .border_b(px(tokens::BORDER_HAIRLINE))
        .border_color(move || palette.get().line)
        .test_id("titlebar")
        .child(left_cluster(palette, state))
        .child(search_field(model, state, search, focus))
        .child(right_flank(model, state, search, focus))
}

/// The left cluster: the brand, then the status line, on the flank that
/// takes half the leftover width. The platform's left inset is this flank's
/// padding, so the wordmark starts where the strip's own padding used to
/// put it.
fn left_cluster(palette: Signal<Palette>, state: UiState) -> impl IntoElement {
    view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_LG))
        .pl(move || title_bar().left + px(tokens::SPACE_LG))
        .child(brand(palette))
        .child(status(state))
}

/// The right flank: the Settings control at its end and the mirror that
/// keeps the search field centered — it takes the other half of the
/// leftover width. Its right padding is the caption buttons' region, the
/// strip's former right inset, and its minimum width is that same region:
/// when the window narrows far enough, the field gives up its own width
/// before the flank lets it slide under the platform's buttons.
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
        .pr(move || title_bar().right + px(tokens::SPACE_LG))
        .child(settings_button(model, state, *search, focus, palette))
}

/// The Settings control: the gear alone at the bar's right end, the
/// affordance the sidebar footer used to carry.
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
        .p(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_SM))
        .hover_wash()
        .hover(|s| s.bg(move || palette.get().row_hover))
        .child(icon(Icon::Settings, tokens::ICON_CHROME, move || {
            palette.get().ink_2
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
        .text_color(move || palette.get().brand_primary)
        .test_id("wordmark")
}

/// The status line: the newest typed notice, or nothing. `flex_1` takes
/// whatever the brand leaves in the left cluster, and `truncate` keeps a
/// long message from pushing the bar's layout around.
fn status(state: UiState) -> impl IntoElement {
    let palette = state.palette;
    let line = move || {
        state.action_status.get().unwrap_or_else(|| {
            state
                .notices
                .get()
                .last()
                .map_or_else(String::new, |notice| notice.message.clone())
        })
    };
    text(line)
        .flex_1()
        .min_w(px(0.0))
        .role_label()
        .truncate()
        .text_color(move || palette.get().ink_3)
        .test_id("status")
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
/// (Escape, a sidebar press) agrees with what the field shows. The muted
/// `Ctrl+K` hint names the shortcut that gets here.
fn search_field(
    model: Stored<UiModel>,
    state: UiState,
    search: &ElementRef,
    focus: super::Focus,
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
                .right(px(tokens::SPACE_MD))
                .top(px(0.0))
                .bottom(px(0.0))
                .flex_row()
                .items_center()
                .pointer_events(PointerEvents::BoxNone)
                .child(dynamic(move || {
                    let show = state.search.get().is_empty() && !state.search_focused.get();
                    when(show, move || {
                        text("Ctrl+K")
                            .role_label()
                            .text_color(move || palette.get().ink_3)
                            .test_id("search-hint")
                            .into_element()
                    })
                    .otherwise(move || view().into_element())
                })),
        )
}
