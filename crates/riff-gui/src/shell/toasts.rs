//! The toast stack: transient and sticky outcomes in the window's lower
//! right. One box-none layer, one card per toast, newest at the bottom.
//!
//! The cards are the only pressable things in the layer; everything around
//! them still belongs to the stage. A card carries a severity glyph and
//! color, a static title, a four-line body, and a 32 px dismiss control.
//! Hover or platform focus freezes the remaining lifetime; the traversal
//! cursor's `ChromeSlot::Toast` rings the newest card and pauses it too.
//! Arrival fades and rises 120 ms unless Reduce Motion is on.

use nsh_core::EllipsizeMode;
use nsh_core::prelude::*;
use riff_backend::app::events::NoticeSeverity;
use riff_backend::app::state::ViewMode;
use riff_backend::domain::messages::ShellKey;

use riff_gui_bridge::state::UiState;
use riff_gui_bridge::toasts::Toast;
use riff_gui_model::i18n::tr;
use riff_gui_theme::Palette;
use riff_gui_theme::icons::{Icon, icon};
use riff_gui_theme::motion::{MotionArrival, MotionWash, toast_entrance};
use riff_gui_theme::tokens;
use riff_gui_theme::type_roles::TypeRole;

use riff_gui_theme::ring::tab_ring;

use super::{ChromeSlot, Focus, Slot};

/// The stack layer: anchored 16 px from the right and 16 px above the
/// player bar, lifted clear of the Up Next panel when that panel is open.
pub(crate) fn layer(state: UiState, focus: Focus) -> impl IntoElement {
    let lift = move || state.queue_open.get() && state.nav.get().view_mode != ViewMode::NowPlaying;
    // The traversal cursor pauses the newest card while it stands on the
    // Toast slot. Reading `toasts` keeps the effect in step when a card
    // arrives or leaves.
    effect(move || {
        let on_toast = focus.is(Slot::Chrome(ChromeSlot::Toast));
        let newest = state.toasts.get().last().map(|toast| toast.id);
        riff_gui_bridge::toasts::set_cursor(state, newest.filter(|_| on_toast));
    });
    view()
        .absolute()
        .right(px(tokens::SPACE_XL))
        .bottom(move || {
            px(if lift() {
                tokens::SPACE_XL + tokens::TOAST_LIFT
            } else {
                tokens::SPACE_XL
            })
        })
        .flex_col()
        .items_end()
        .gap(px(tokens::TOAST_GAP))
        .pointer_events(PointerEvents::BoxNone)
        .test_id("toast-stack")
        .child(each(
            state.toasts,
            |toast| toast.id,
            move |toast: ReadSignal<Toast>, _| toast_card(state, focus, toast),
        ))
}

/// One card. The newest card paints the arrow cursor's ring; the dismiss
/// button is the Tab stop and paints the native focus ring. The card itself
/// is not focusable, so the stack adds no extra Tab stop.
fn toast_card(state: UiState, focus: Focus, toast: ReadSignal<Toast>) -> AnyElement {
    let palette = state.palette;
    let severity = move || toast.get().severity;
    let is_newest = move || state.toasts.get().last().map(|t| t.id) == Some(toast.get().id);
    let arrow_focused = move || is_newest() && focus.is(Slot::Chrome(ChromeSlot::Toast));
    let id = toast.get().id;
    let dismiss = view()
        .w(px(tokens::TOAST_DISMISS))
        .h(px(tokens::TOAST_DISMISS))
        .flex_row()
        .items_center()
        .justify_center()
        .rounded(px(tokens::RADIUS_SM))
        .on_press(move || riff_gui_bridge::toasts::dismiss(state, id))
        .label(tr(ShellKey::ToastsDismiss))
        .test_id("toast-dismiss")
        .hover_wash()
        .hover(move |s| s.bg(move || palette.get().surface_3))
        .on_focus(move || riff_gui_bridge::toasts::set_focused(state, id, true))
        .on_blur(move || riff_gui_bridge::toasts::set_focused(state, id, false))
        .child(icon(Icon::Close, tokens::ICON_INLINE, move || {
            palette.get().ink_2
        }));
    let card = view()
        .w(px(tokens::TOAST_W))
        .flex_row()
        .items_start()
        .gap(px(tokens::SPACE_MD))
        .py(px(tokens::SPACE_LG))
        .px(px(tokens::SPACE_XL))
        .rounded(px(tokens::RADIUS_MD))
        .border(px(tokens::BORDER_HAIRLINE))
        .border_color(move || {
            if arrow_focused() {
                palette.get().focus_ring
            } else {
                palette.get().border
            }
        })
        .bg(move || palette.get().surface_2)
        .label(move || {
            let toast = toast.get();
            format!(
                "{}, {}, {}",
                tr(severity_word(toast.severity)),
                toast.title,
                toast.body
            )
        })
        .on_mouse_enter(move |_: &MouseEvent| riff_gui_bridge::toasts::set_hovered(state, id, true))
        .on_mouse_leave(move |_: &MouseEvent| {
            riff_gui_bridge::toasts::set_hovered(state, id, false);
        })
        .test_id("toast-card")
        .child(icon(
            severity_icon(severity()),
            tokens::ICON_INLINE,
            move || severity_color(palette.get(), severity()),
        ))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_col()
                .gap(px(tokens::SPACE_XS))
                .child(
                    text(move || toast.get().title)
                        .role_label_strong()
                        .text_color(move || palette.get().ink)
                        .test_id("toast-title"),
                )
                .child(
                    text(move || toast.get().body.clone())
                        .role_body()
                        .number_of_lines(tokens::TOAST_BODY_LINES)
                        .text_overflow(EllipsizeMode::Tail)
                        .text_color(move || palette.get().ink_2)
                        .test_id("toast-body"),
                ),
        )
        .child(tab_ring(dismiss, palette));
    card.arriving(toast_entrance()).into_element()
}

fn severity_word(severity: NoticeSeverity) -> ShellKey {
    match severity {
        NoticeSeverity::Success => ShellKey::ToastsSeveritySuccess,
        NoticeSeverity::Info => ShellKey::ToastsSeverityInfo,
        NoticeSeverity::Warning => ShellKey::ToastsSeverityWarning,
        NoticeSeverity::Error => ShellKey::ToastsSeverityError,
    }
}

fn severity_icon(severity: NoticeSeverity) -> Icon {
    match severity {
        NoticeSeverity::Success => Icon::Check,
        NoticeSeverity::Info => Icon::Info,
        NoticeSeverity::Warning => Icon::TriangleAlert,
        NoticeSeverity::Error => Icon::OctagonAlert,
    }
}

fn severity_color(palette: Palette, severity: NoticeSeverity) -> Hsla {
    match severity {
        NoticeSeverity::Success => palette.success,
        NoticeSeverity::Info => palette.info,
        NoticeSeverity::Warning => palette.warning,
        NoticeSeverity::Error => palette.error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The toasts' three-severity stack relies on shape carrying severity:
    /// the three non-Info severities must not share a glyph.
    #[test]
    fn success_warning_and_error_have_distinct_glyphs_and_words() {
        assert_eq!(severity_icon(NoticeSeverity::Success), Icon::Check);
        assert_eq!(severity_icon(NoticeSeverity::Warning), Icon::TriangleAlert);
        assert_eq!(severity_icon(NoticeSeverity::Error), Icon::OctagonAlert);
        assert_ne!(
            severity_icon(NoticeSeverity::Success),
            severity_icon(NoticeSeverity::Warning)
        );
        assert_ne!(
            severity_icon(NoticeSeverity::Warning),
            severity_icon(NoticeSeverity::Error)
        );
        assert_eq!(
            riff_gui_model::i18n::tr_in("en", severity_word(NoticeSeverity::Success), &[]),
            "Success"
        );
        assert_eq!(
            riff_gui_model::i18n::tr_in("en", severity_word(NoticeSeverity::Warning), &[]),
            "Warning"
        );
        assert_eq!(
            riff_gui_model::i18n::tr_in("en", severity_word(NoticeSeverity::Error), &[]),
            "Error"
        );
    }
}
