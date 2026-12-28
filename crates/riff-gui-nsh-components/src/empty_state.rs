//! The empty state: the one block every empty surface paints instead of
//! nothing, the egui crate's `ui/browser.rs` `empty_state` (title over
//! hint, centered, muted). An empty listing and the inspector's stale
//! selection share it; the caller supplies the copy and the glyph.

use nsh_core::prelude::*;

use riff_gui_nsh_theme::icons::{Icon, icon};
use riff_gui_nsh_theme::tokens;
use riff_gui_nsh_theme::type_roles::TypeRole;

/// The empty state: glyph, title, hint. The title is the surface's own
/// words; the hint says what would fill the space, produced lazily so a
/// surface whose hint depends on live state (a needle, a count) uses this
/// block instead of copying it. The glyph defaults to the music mark; a
/// surface with its own identity passes one to [`state_with_glyph`].
pub fn state(
    palette: Signal<riff_gui_nsh_theme::Palette>,
    title: impl Into<String>,
    hint: impl Fn() -> String + Clone + 'static,
) -> impl IntoElement {
    block(palette, Icon::Music, title.into(), hint, None)
}

/// [`state`] with the surface's own glyph: a folder, a list, a disc, a
/// search mark.
pub fn state_with_glyph(
    palette: Signal<riff_gui_nsh_theme::Palette>,
    glyph: Icon,
    title: impl Into<String>,
    hint: impl Fn() -> String + Clone + 'static,
) -> impl IntoElement {
    block(palette, glyph, title.into(), hint, None)
}

/// The empty state with one action under the hint, a first-run surface's
/// way into the one place its next step lives, so the copy and the control
/// agree.
pub fn state_with_action(
    palette: Signal<riff_gui_nsh_theme::Palette>,
    title: impl Into<String>,
    hint: impl Fn() -> String + Clone + 'static,
    action: impl Fn() -> AnyElement + 'static,
) -> impl IntoElement {
    block(palette, Icon::Music, title.into(), hint, Some(action()))
}

/// [`state_with_action`] with the surface's own glyph. The action is one
/// element; a pair of controls travels as the row the caller builds.
pub fn state_with_action_glyph(
    palette: Signal<riff_gui_nsh_theme::Palette>,
    glyph: Icon,
    title: impl Into<String>,
    hint: impl Fn() -> String + Clone + 'static,
    action: impl Fn() -> AnyElement + 'static,
) -> impl IntoElement {
    block(palette, glyph, title.into(), hint, Some(action()))
}

/// [`state_with_glyph`] with the action optional at build time, for the
/// query-aware chooser: its filtered branch has no next step to offer. The
/// option is not a placeholder child, a zero-height child would still take
/// a `gap`.
pub fn state_with_optional_action(
    palette: Signal<riff_gui_nsh_theme::Palette>,
    glyph: Icon,
    title: impl Into<String>,
    hint: impl Fn() -> String + Clone + 'static,
    action: Option<AnyElement>,
) -> impl IntoElement {
    block(palette, glyph, title.into(), hint, action)
}

fn block(
    palette: Signal<riff_gui_nsh_theme::Palette>,
    glyph: Icon,
    title: String,
    hint: impl Fn() -> String + Clone + 'static,
    action: Option<AnyElement>,
) -> impl IntoElement {
    let mut block = view()
        .flex_1()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(tokens::SPACE_SM))
        .test_id("empty-state")
        .child(icon(glyph, tokens::ICON_INLINE, move || {
            palette.get().ink_3
        }))
        .child(
            text(title)
                .role_body()
                .text_center()
                .max_w(px(tokens::EMPTY_TEXT_MAX_W))
                .text_color(move || palette.get().ink_2),
        )
        .child(
            text(hint)
                .role_label()
                .text_center()
                .max_w(px(tokens::EMPTY_TEXT_MAX_W))
                .text_color(move || palette.get().ink_3),
        );
    if let Some(action) = action {
        block = block.child(action);
    }
    block
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::Runtime;

    /// Every empty-state constructor builds against the theme's own palette
    /// constructor, with and without an action: the builders read the
    /// palette signal, so a runtime is entered for the probe.
    #[test]
    fn every_empty_state_builds() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let palette = signal(riff_gui_nsh_theme::palette::dark());
        let hint = || "Nothing here yet".to_owned();
        let _ = state(palette, "Nothing", hint).into_element();
        let _ = state_with_glyph(palette, Icon::Folder, "Nothing", hint).into_element();
        let _ =
            state_with_action(palette, "Nothing", hint, || view().into_element()).into_element();
        let _ = state_with_action_glyph(palette, Icon::Folder, "Nothing", hint, || {
            view().into_element()
        })
        .into_element();
        let _ =
            state_with_optional_action(palette, Icon::List, "Nothing", hint, None).into_element();
        let _ = state_with_optional_action(
            palette,
            Icon::List,
            "Nothing",
            hint,
            Some(view().into_element()),
        )
        .into_element();
    }
}
