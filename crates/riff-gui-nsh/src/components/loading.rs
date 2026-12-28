//! The loading state: the block a stage paints while its first read is in
//! flight. One spinner and one word, never a guess at what the answer will
//! be; the empty state waits for the read to land.

use nsh_core::prelude::*;
use riff_backend::domain::messages::ComponentsKey;

use crate::i18n::tr;
use riff_gui_nsh_theme::icons::{Icon, icon};
use riff_gui_nsh_theme::tokens;
use riff_gui_nsh_theme::type_roles::TypeRole;

/// The loading block: a spinning refresh glyph over the muted word the
/// surface says while it waits. It fills the listing's empty slot, so a
/// stage whose rows have not been read yet shows it instead of the empty
/// state.
pub fn state(palette: Signal<riff_gui_nsh_theme::Palette>) -> impl IntoElement {
    view()
        .flex_1()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(tokens::SPACE_MD))
        .accessible(true)
        .label(tr(ComponentsKey::LoadingLabel))
        .test_id("loading-state")
        .child(spinner(palette))
        .child(
            text(tr(ComponentsKey::LoadingText))
                .role_body()
                .text_color(move || palette.get().ink_3),
        )
}

/// The spinner: a turning glyph while the read is in flight, held still
/// under Reduce Motion — the word already says the state, so the motion is
/// the one part of the block the preference can remove.
fn spinner(palette: Signal<riff_gui_nsh_theme::Palette>) -> impl IntoElement {
    let glyph = icon(Icon::RefreshCw, tokens::ICON_CHROME, move || {
        palette.get().ink_3
    })
    .test_id("loading-spinner");
    if riff_gui_nsh_theme::motion::wants_reduced_motion() {
        glyph
    } else {
        glyph.animate_spin()
    }
}

/// The empty slot's one chooser: the loading block while `loading` holds,
/// the caller's empty block once the read has landed. Kept here so every
/// listing asks the same question and no empty state can precede its read.
/// The wrapper takes the list's viewport height, so the block centers in
/// the listing's full body instead of at the top of a content-sized cell.
pub fn or_empty(
    palette: Signal<riff_gui_nsh_theme::Palette>,
    viewport_height: Signal<f32>,
    loading: impl Fn() -> bool + 'static,
    empty: impl Fn() -> AnyElement + 'static,
) -> AnyElement {
    let body = dynamic(move || {
        if loading() {
            state(palette).into_element()
        } else {
            empty()
        }
    });
    view()
        .w_full()
        .h(move || px(viewport_height.get()))
        .flex_col()
        .child(body)
        .into_element()
}
