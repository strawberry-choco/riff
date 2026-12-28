//! The text button family: one builder per weight and density, so a screen
//! names the button it wants instead of copying the chain. Every variant
//! wraps [`riff_gui_nsh_theme::ring::tab_ring`], so the reserved hairline
//! and the Tab ring are the same on every button.
//!
//! The three weights are the visual kinds: a brand-filled primary, a
//! hairline secondary, and a danger whose label takes the error ink on the
//! same hairline. The three densities are the recipes the screens already
//! paint: the settings pages' standard box, the editors' compact one, and
//! the queue and playlist headers' dense one.

use nsh_core::element::text as text_element;
use nsh_core::prelude::*;

use riff_gui_nsh_theme::Palette;
use riff_gui_nsh_theme::motion::MotionWash;
use riff_gui_nsh_theme::palette::BRAND_400;
use riff_gui_nsh_theme::ring::tab_ring;
use riff_gui_nsh_theme::tokens;
use riff_gui_nsh_theme::type_roles::TypeRole;

/// A text button's visual weight.
#[derive(Debug, Clone, Copy)]
pub enum Weight {
    /// The brand fill, ink reversed out of it.
    Primary,
    /// The hairline outline in secondary ink.
    Secondary,
    /// The hairline outline with the label in the error ink.
    Danger,
}

/// A text button's box: its padding, type role, and rest/hover recipe.
#[derive(Debug, Clone, Copy)]
pub enum Density {
    /// The settings pages' box: body ink at 8 x 6 px, the outlined weights
    /// carrying a visible hairline at rest.
    Standard,
    /// The editors' box: label ink at 8 x 4 px, no visible border.
    Compact,
    /// The queue and playlist headers' box: label ink at 6 x 4 px.
    Dense,
}

/// A text button of `weight` and `density`, with the Tab ring reserved.
///
/// `label` is the automation (accessibility) name; `text_label` is the text
/// the button shows, so a short visible word can carry a fuller name.
pub fn text(
    palette: Signal<Palette>,
    id: &'static str,
    label: impl Into<String>,
    text_label: impl Into<String>,
    weight: Weight,
    density: Density,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let label: String = label.into();
    let text_label: String = text_label.into();
    match density {
        Density::Standard => {
            standard(palette, id, label, text_label, weight, on_press).into_element()
        }
        Density::Compact => {
            compact(palette, id, label, text_label, weight, on_press).into_element()
        }
        Density::Dense => dense(palette, id, label, text_label, weight, on_press).into_element(),
    }
}

/// The ink each weight paints its label in.
fn ink(palette: Signal<Palette>, weight: Weight) -> impl Fn() -> Hsla + 'static {
    move || match weight {
        Weight::Primary => palette.get().on_brand,
        Weight::Secondary => palette.get().ink_2,
        Weight::Danger => palette.get().error,
    }
}

/// The settings recipe: body ink in the standard box.
fn standard(
    palette: Signal<Palette>,
    id: &'static str,
    label: String,
    text_label: String,
    weight: Weight,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let base = view()
        .on_press(on_press)
        .test_id(id)
        .label(label)
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(tokens::SPACE_SM))
        .px(px(tokens::SPACE_MD))
        .py(px(tokens::SPACE_SM))
        .rounded(px(tokens::RADIUS_SM))
        .child(
            text_element(text_label)
                .role_body()
                .text_color(ink(palette, weight)),
        );
    let element = match weight {
        Weight::Primary => base.bg(move || palette.get().brand_primary),
        Weight::Secondary | Weight::Danger => base
            .hover_wash()
            .hover(|s| s.bg(move || palette.get().row_hover)),
    };
    // One ring for every weight: the Tab helper reserves the hairline (a
    // transparent border at rest, so focus never shifts geometry), and the
    // outlined weights repaint that rest border in their own colour. The
    // focus state's colour still wins while the core holds focus.
    let element = tab_ring(element, palette);
    match weight {
        Weight::Primary => element,
        Weight::Secondary | Weight::Danger => element.border_color(move || match weight {
            Weight::Danger => palette.get().line,
            _ => palette.get().border,
        }),
    }
}

/// The editors' recipe: label ink in the compact box.
fn compact(
    palette: Signal<Palette>,
    id: &'static str,
    label: String,
    text_label: String,
    weight: Weight,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    quiet(
        palette,
        id,
        label,
        text_label,
        weight,
        tokens::SPACE_MD,
        on_press,
    )
}

/// The queue and playlist headers' recipe: label ink in the dense box.
fn dense(
    palette: Signal<Palette>,
    id: &'static str,
    label: String,
    text_label: String,
    weight: Weight,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    quiet(
        palette,
        id,
        label,
        text_label,
        weight,
        tokens::SPACE_SM,
        on_press,
    )
}

/// The compact and dense recipe: label ink in a flat box with `horizontal`
/// inset on each side.
fn quiet(
    palette: Signal<Palette>,
    id: &'static str,
    label: String,
    text_label: String,
    weight: Weight,
    horizontal: f32,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let base = view()
        .on_press(on_press)
        .test_id(id)
        .label(label)
        .flex_row()
        .items_center()
        .justify_center()
        .px(px(horizontal))
        .py(px(tokens::SPACE_XS))
        .rounded(px(tokens::RADIUS_SM))
        .child(
            text_element(text_label)
                .role_label()
                .text_color(ink(palette, weight)),
        );
    let element = match weight {
        Weight::Primary => base
            .bg(move || palette.get().brand_primary)
            .hover_wash()
            .hover(|s| s.bg(BRAND_400)),
        Weight::Secondary | Weight::Danger => base
            .hover_wash()
            .hover(|s| s.bg(move || palette.get().row_hover)),
    };
    tab_ring(element, palette)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::Runtime;

    /// Each weight paints its label in its own ink: the primary reverses out
    /// of the brand fill, the secondary takes the second ink, the danger the
    /// error ink. The button builder itself reserves the Tab ring, which
    /// reads the core's environment, so the ink mapping is the pure half a
    /// runtime-entered test can judge.
    #[test]
    fn each_weight_paints_its_own_ink() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let palette = signal(riff_gui_nsh_theme::palette::dark());
        let p = palette.get();
        assert_eq!(ink(palette, Weight::Primary)(), p.on_brand);
        assert_eq!(ink(palette, Weight::Secondary)(), p.ink_2);
        assert_eq!(ink(palette, Weight::Danger)(), p.error);
    }
}
