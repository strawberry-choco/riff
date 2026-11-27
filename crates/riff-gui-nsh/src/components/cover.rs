//! The cover tile: one artwork identity's pixels from the View half, or an
//! idle well while nothing is held. The egui crate's `ui/artwork.rs` split
//! the surface into a texture map and per-surface placeholders; here the
//! View half is [`crate::model::CoverViews`] and the wells are elements
//! (the `surface_2` well with the music glyph for rows, the vertical
//! `surface_2`-to-`surface_3` gradient for the player bar) so there is
//! nothing to cache or account, and they stay exempt from the View half's
//! bounds the way the egui tiles were.
//!
//! The tile renders from bindings only: the identity closure runs inside
//! them (a recycled cell re-resolves under its new row), the covers
//! revision signal is read beside the lookup (an arrival repaints the miss
//! that waited for it, P0 correction 21), and the `ImageSrc` clone per
//! binding run is the map's contract, not a per-frame copy of pixels.
//! Requests are NOT made here: rows are served by the list's prefetch
//! window, the inspector asks in its own effect — a render binding must
//! never mutate the cache's sets.

use nsh_core::prelude::*;
use riff_backend::app::traits::RequestedSize;

use crate::bridge::UiModel;
use crate::bridge::covers::cover_cache_key;
use crate::bridge::state::UiState;
use crate::theme::tokens;

/// The tile for `identity` at `requested`, filling the box the caller gives
/// it: the shared music well while no pixels are held. A miss paints the
/// well; the branch flips when the lookup's answer does, an arrival
/// rebuilding the image branch and an eviction the well.
pub fn tile(
    model: Stored<UiModel>,
    state: UiState,
    identity: impl Fn() -> String + Clone + 'static,
    requested: RequestedSize,
) -> impl IntoElement {
    tile_with(
        model,
        state,
        identity,
        requested,
        Placeholder::Well {
            radius: tokens::RADIUS_XS,
        },
    )
}

/// [`tile`] with the caller's choice of idle well. The player bar is the
/// one surface whose well is the gradient block the egui bar painted
/// rather than the music tile; the corner radius travels with the variant
/// because each surface rounds its own box differently.
pub fn tile_with(
    model: Stored<UiModel>,
    state: UiState,
    identity: impl Fn() -> String + Clone + 'static,
    requested: RequestedSize,
    placeholder: Placeholder,
) -> impl IntoElement {
    let palette = state.palette;
    let covers = state.covers;
    let resolve = move || {
        let _ = covers.get();
        let key = cover_cache_key(&identity(), requested);
        model.with(|m| m.cover_views.get(&key).cloned())
    };
    let hit = resolve.clone();
    when(move || hit().is_some(), {
        let resolve = resolve.clone();
        move || {
            let held = resolve();
            image(move || held.clone().expect("the branch only shows on a hit"))
                .w_full()
                .h_full()
        }
    })
    .otherwise(move || paint_placeholder(palette, placeholder))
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
    palette: Signal<crate::theme::Palette>,
    placeholder: Placeholder,
) -> impl IntoElement {
    let radius = placeholder.radius();
    match placeholder {
        Placeholder::Well { .. } => view()
            .w_full()
            .h_full()
            .bg(move || palette.get().surface_2)
            .rounded(px(radius))
            .items_center()
            .justify_center()
            .test_id("cover-placeholder")
            .child(
                text("\u{266a}")
                    .text_size(px(tokens::PLACEHOLDER_GLYPH))
                    .text_color(move || palette.get().ink_3),
            )
            .into_element(),
        Placeholder::Gradient { .. } => view()
            .w_full()
            .h_full()
            .bg_linear_to_b()
            .gradient_from(move || palette.get().surface_2)
            .gradient_to(move || palette.get().surface_3)
            .rounded(px(radius))
            .into_element(),
    }
}
