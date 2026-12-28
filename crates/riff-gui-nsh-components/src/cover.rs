//! The cover tile: one artwork identity's pixels from the caller's lookup, or
//! an idle well while nothing is held. The wells are elements (the `surface_2`
//! well with the music glyph for rows, the vertical `surface_2`-to-`surface_3`
//! gradient for the player bar) so there is nothing to cache or account.
//!
//! The tile renders from bindings only: the identity closure and the lookup
//! run inside them (a recycled cell re-resolves under its new row), and the
//! caller's lookup is where the covers revision is read beside the lookup (an
//! arrival repaints the miss that waited for it, P0 correction 21). Requests
//! are NOT made here: rows are served by the list's prefetch window, the
//! inspector asks in its own effect — a render binding must never mutate the
//! cache's sets.
//!
//! Two sizings, one lookup. The row, bar and hero slots are fixed squares,
//! so their art fills the box ([`Sizing::Fill`]). The inspector's column has
//! no fixed art height, so its tile fills the width and takes the height the
//! pixels' aspect ratio asks for ([`Sizing::Aspect`]) — the readout below it
//! flows under the art that is drawn, not under a box the art is cropped
//! into.

use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use riff_gui_nsh_theme::Palette;
use riff_gui_nsh_theme::tokens;
use riff_persistence::thumbnail::RequestedSize;

/// The tile for `identity` at `requested`, filling the box the caller gives
/// it: the shared music well while no pixels are held. A miss paints the
/// well; the branch flips when the lookup's answer does, an arrival
/// rebuilding the image branch and an eviction the well.
pub fn tile(
    palette: Signal<Palette>,
    identity: impl Fn() -> String + Clone + 'static,
    requested: RequestedSize,
    lookup: impl Fn(&str, RequestedSize) -> Option<ImageSrc> + Clone + 'static,
) -> impl IntoElement {
    tile_with(
        palette,
        identity,
        requested,
        lookup,
        Placeholder::Well {
            radius: tokens::RADIUS_XS,
        },
        Sizing::Fill,
    )
}

/// [`tile`] for a slot with no art height of its own: the image fills the
/// caller's width and takes the height its own aspect ratio asks for, so the
/// siblings after it sit below the displayed art. The inspector's readout is
/// the one such surface; an artless well turns square, since there are no
/// pixels to take a ratio from.
pub fn tile_natural(
    palette: Signal<Palette>,
    identity: impl Fn() -> String + Clone + 'static,
    requested: RequestedSize,
    lookup: impl Fn(&str, RequestedSize) -> Option<ImageSrc> + Clone + 'static,
) -> impl IntoElement {
    tile_with(
        palette,
        identity,
        requested,
        lookup,
        Placeholder::Well {
            radius: tokens::RADIUS_XS,
        },
        Sizing::Aspect,
    )
}

/// [`tile`] with the caller's choice of idle well. The player bar is the
/// one surface whose well is the gradient block the egui bar painted
/// rather than the music tile; the corner radius travels with the variant
/// because each surface rounds its own box differently.
pub fn tile_with(
    palette: Signal<Palette>,
    identity: impl Fn() -> String + Clone + 'static,
    requested: RequestedSize,
    lookup: impl Fn(&str, RequestedSize) -> Option<ImageSrc> + Clone + 'static,
    placeholder: Placeholder,
    sizing: Sizing,
) -> impl IntoElement {
    let resolve = move || lookup(&identity(), requested);
    let hit = resolve.clone();
    when(move || hit().is_some(), {
        let resolve = resolve.clone();
        move || match resolve() {
            Some(held) => {
                let art = image(held).w_full();
                match sizing {
                    Sizing::Fill => art.h_full().into_element(),
                    Sizing::Aspect => art.into_element(),
                }
            }
            // An eviction between the hit check and this branch paints the
            // well rather than panicking.
            None => paint_placeholder(palette, placeholder, sizing).into_element(),
        }
    })
    .otherwise(move || paint_placeholder(palette, placeholder, sizing))
}

/// How a tile fills the slot its caller gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sizing {
    /// Fill the caller's box on both axes. Every such slot is square, so
    /// only art that is not square gets cropped.
    Fill,
    /// Fill the caller's width and take the height the art's pixels ask for
    /// (their own aspect ratio). An artless well turns square.
    Aspect,
}

/// The idle block a cover miss paints.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Placeholder {
    /// The shared music well: a `surface_2` block with the `ink_3` glyph at
    /// [`tokens::PLACEHOLDER_GLYPH`].
    Well { radius: f32 },
    /// The vertical `surface_2`-to-`surface_3` gradient the egui player bar
    /// painted under its cover, with no glyph. Identified by the surface
    /// wrapper that owns it (`player-cover`), not by the shared
    /// `cover-placeholder` id the list tiles carry: it is a bar well, not a
    /// row tile.
    Gradient { radius: f32 },
}

impl Placeholder {
    fn radius(self) -> f32 {
        match self {
            Self::Well { radius } | Self::Gradient { radius } => radius,
        }
    }
}

/// The shared placeholder block: the `surface_2` well with a music glyph
/// (the egui tile's design, as an element), or the player bar's gradient.
///
/// The glyph is text, not `svg()`. The tile rebuilds whenever the covers
/// revision moves (every artless verdict bumps it), and re-mounting an SVG
/// inside a recycled list cell painted the framework's broken-image block in
/// the live drive. A text glyph has no asset to re-register and renders the
/// same design.
fn paint_placeholder(
    palette: Signal<Palette>,
    placeholder: Placeholder,
    sizing: Sizing,
) -> impl IntoElement {
    let radius = placeholder.radius();
    let block = match placeholder {
        Placeholder::Well { .. } => view()
            .bg(move || palette.get().surface_2)
            .rounded(px(radius))
            .items_center()
            .justify_center()
            .test_id("cover-placeholder")
            .child(
                text("\u{266a}")
                    .text_size(px(tokens::PLACEHOLDER_GLYPH))
                    .text_color(move || palette.get().ink_3),
            ),
        Placeholder::Gradient { .. } => view()
            .bg_linear_to_b()
            .gradient_from(move || palette.get().surface_2)
            .gradient_to(move || palette.get().surface_3)
            .rounded(px(radius)),
    };
    match sizing {
        Sizing::Fill => block.w_full().h_full().into_element(),
        Sizing::Aspect => block.w_full().aspect_square().into_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::reactive::Runtime;

    /// A tile builds against the theme's palette constructor with a lookup
    /// that answers a hit and one that answers a miss, with no app state and
    /// no runtime: the builders read the palette signal only inside the
    /// bindings, which a runtime-entered probe forces.
    #[test]
    fn tile_builds_for_a_hit_and_a_miss() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let palette = signal(riff_gui_nsh_theme::palette::dark());
        let size = RequestedSize {
            width: 56,
            height: 56,
        };
        let hit = |_identity: &str, _requested: RequestedSize| {
            Some(ImageSrc::rgba(1, 1, vec![255, 255, 255, 255]))
        };
        let miss = |_identity: &str, _requested: RequestedSize| None;
        let identity = || "track".to_owned();
        let _ = tile(palette, identity, size, hit).into_element();
        let _ = tile(palette, identity, size, miss).into_element();
        let _ = tile_natural(palette, identity, size, hit).into_element();
        let _ = tile_with(
            palette,
            identity,
            size,
            hit,
            Placeholder::Gradient {
                radius: tokens::RADIUS_MD,
            },
            Sizing::Fill,
        )
        .into_element();
    }
}
