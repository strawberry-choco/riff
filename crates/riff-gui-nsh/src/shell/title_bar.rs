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

use std::time::Duration;

use nsh_base::input;
use nsh_core::desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes};
use nsh_core::element::desktop::{current_window, title_bar};
use nsh_core::element::{ImageSrc, svg};
use nsh_core::prelude::*;
use riff_backend::app::events::{NoticeSeverity, NoticeSource};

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
/// take pointer events over their slice of it. The brand-and-status cluster
/// fills the left, the settings flank fills the right, and the search field
/// rides above both on a full-width layer centered on the strip. Centering
/// the field on the strip itself — not on the leftover space between two
/// flanks of unequal minimums — is what keeps it on the window's center
/// line: the caption reservation inflates the right flank, so a field laid
/// out between them drifts left by half that reservation. The platform's
/// window controls are handled by the flanks rather than by the strip's
/// padding — the left inset starts the brand past them, the right inset is
/// the settings flank's own padding, which reserves the caption buttons'
/// width (as the chrome spike proved the widths report) while leaving the
/// strip's padding box symmetric.
pub fn bar(
    model: Stored<UiModel>,
    state: UiState,
    search: &ElementRef,
    focus: super::Focus,
) -> impl IntoElement {
    let palette = state.palette;
    // The status line's clock: the revision names the line on screen, and
    // the dismissed marker names the revision the reader or the timer hid.
    // A newer notice or action status increments the revision, which is what
    // un-hides the slot, so a dismiss only ever silences the line it saw.
    let status_revision = signal(0u64);
    let status_dismissed = signal(0u64);
    let status_seen = signal((0usize, None::<String>, None::<String>));
    // The clear control's one-shot focus request: the epoch remount drops
    // the field's focus, so the new input's first layout consumes this and
    // focuses its node. Local to the strip because nothing outside the
    // search pill asks the field for focus.
    let search_refocus = signal(0u64);
    effect(move || {
        let notices = state.notices.get();
        let key = (
            notices.len(),
            notices.last().map(|notice| notice.message.clone()),
            state.action_status.get(),
        );
        if status_seen.get_untracked() != key {
            status_seen.set(key);
            status_revision.update(|revision| *revision += 1);
            let current = status_revision.get_untracked();
            set_timeout(Duration::from_secs(6), move || {
                if status_revision.get_untracked() == current {
                    status_dismissed.set(current);
                    // A handler line must not outlive its display and mask a
                    // newer typed notice; clearing it lets the notice show.
                    state.action_status.set(None);
                }
            });
        }
    });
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
        .child(left_cluster(
            palette,
            state,
            status_revision,
            status_dismissed,
        ))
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

/// The left cluster: the brand, then the status line, on the left half of
/// the strip. Its right padding is the field's half-width plus the gutter
/// the in-flow layout used to leave, so the status line stops before the
/// centered pill exactly where it stopped between the two flanks — the
/// field's move to its own layer must not let a long notice run under it.
/// The platform's left inset is this flank's padding, so the wordmark starts
/// where the strip's own padding used to put it.
fn left_cluster(
    palette: Signal<Palette>,
    state: UiState,
    status_revision: Signal<u64>,
    status_dismissed: Signal<u64>,
) -> impl IntoElement {
    view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_LG))
        .pl(move || title_bar().left + px(tokens::SPACE_LG))
        .pr(px(tokens::TITLEBAR_STATUS_RESERVE))
        .pointer_events(PointerEvents::BoxNone)
        .child(brand(palette))
        .child(status(state, status_revision, status_dismissed))
}

/// The right flank: the Settings control at its end, under the centered
/// search layer. Its right padding is the caption buttons' region, the
/// strip's former right inset, and its minimum width is that same region.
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
        .text_color(move || palette.get().brand_ink)
        .test_id("wordmark")
}

/// The status line: the handler's action status or the newest typed notice,
/// painted at the notice's own severity (error, warning, muted ink for
/// info), with the source's glyph and a dismiss control. `flex_1` takes
/// whatever the brand leaves in the left cluster, and `truncate` keeps a
/// long message from pushing the bar's layout around.
///
/// The line hides when the reader dismisses it or six seconds pass, and a
/// newer notice or action status brings the slot back: the revision signal
/// is the line's identity, the dismissed signal the revision that was
/// silenced. `action_status` carries no typed severity, so it paints as
/// secondary ink without a source glyph.
fn status(state: UiState, revision: Signal<u64>, dismissed: Signal<u64>) -> impl IntoElement {
    let palette = state.palette;
    let line = move || -> Option<StatusLine> {
        if revision.get() <= dismissed.get() {
            return None;
        }
        if let Some(message) = state.action_status.get().filter(|line| !line.is_empty()) {
            return Some(StatusLine {
                message,
                ink: palette.get().ink_2,
                glyph: None,
            });
        }
        state.notices.get().last().map(|notice| StatusLine {
            message: notice.message.clone(),
            ink: severity_ink(&notice.severity, palette.get()),
            glyph: Some(source_glyph(&notice.source)),
        })
    };
    view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap(px(tokens::SPACE_XS))
        .child(dynamic(move || {
            let line = line();
            let message = line
                .as_ref()
                .map_or_else(String::new, |line| line.message.clone());
            let ink = line
                .as_ref()
                .map_or_else(|| palette.get().ink_3, |line| line.ink);
            let glyph = line.as_ref().and_then(|line| line.glyph);
            let shown = line.is_some();
            let row = view()
                .flex_1()
                .min_w(px(0.0))
                .flex_row()
                .items_center()
                .gap(px(tokens::SPACE_XS))
                .when_some(glyph, move |row, glyph| {
                    row.child(icon(glyph, tokens::ICON_INLINE, move || ink))
                })
                .child(
                    text(message)
                        .flex_1()
                        .min_w(px(0.0))
                        .role_label()
                        .truncate()
                        .text_color(move || ink)
                        .test_id("status"),
                );
            let row = if shown {
                row.child(dismiss(palette, state, revision, dismissed))
            } else {
                row
            };
            row.into_element()
        }))
}

/// One rendered status line: the words, the ink the severity earns, and the
/// source's glyph when the line came from a typed notice.
struct StatusLine {
    message: String,
    ink: Hsla,
    glyph: Option<Icon>,
}

/// The severity's ink: an error paints the error token, a warning the
/// warning token, and info stays at secondary ink, the same hierarchy the
/// settings rows use for outcomes.
fn severity_ink(severity: &NoticeSeverity, palette: Palette) -> Hsla {
    match severity {
        NoticeSeverity::Error => palette.error,
        NoticeSeverity::Warning => palette.warning,
        NoticeSeverity::Info => palette.ink_2,
    }
}

/// The glyph that names where a notice came from, so "Tag save failed" does
/// not look like a scan failure or a playback error.
fn source_glyph(source: &NoticeSource) -> Icon {
    match source {
        NoticeSource::Playback => Icon::Play,
        NoticeSource::Scan => Icon::RefreshCw,
        NoticeSource::TagEdit => Icon::Pencil,
        NoticeSource::Library => Icon::Library,
        NoticeSource::Settings => Icon::Settings,
        NoticeSource::System => Icon::Music,
        NoticeSource::ReplayGain => Icon::VolumeHigh,
    }
}

/// The status line's dismiss control: a small close at the line's end that
/// silences the revision on screen. It is a native Tab stop with the same
/// ring as every other chrome control.
fn dismiss(
    palette: Signal<Palette>,
    state: UiState,
    revision: Signal<u64>,
    dismissed: Signal<u64>,
) -> impl IntoElement {
    let button = view()
        .on_press(move || {
            dismissed.set(revision.get_untracked());
            // The dismissed handler line is gone, not merely hidden, so the
            // next notice can take the slot.
            state.action_status.set(None);
        })
        .test_id("status-dismiss")
        .label("Dismiss notification")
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
