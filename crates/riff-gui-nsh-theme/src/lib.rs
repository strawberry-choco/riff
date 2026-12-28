#![forbid(unsafe_code)]
//! The riff design system on nsh: the port of the egui store
//! (`crates/riff-gui-theme/src/theme.rs`, ADR 0004) into the modules
//! the plan names. The authoritative runtime store is the
//! `Signal<Palette>` the app owns — every riff surface reads its colors
//! from that signal, `theme.json` only restyles `nsh_base` defaults, and
//! the ADR's N2 amendment records the arrangement.
//!
//! - [`palette`] — the 19 color slots and the four variants (dark, light,
//!   and the two High Contrast token sets over them). `Palette` construction
//!   is confined to this crate by `strata.toml`'s `[[authority]]` rule;
//!   other crates call [`palette::dark`], [`palette::light`],
//!   [`palette::high_contrast`] and [`palette::of`].
//! - [`tokens`] — the type scale, radii, spacing, motion durations, chrome
//!   dimensions and the menu/window shadows.
//! - [`type_roles`] — the DESIGN.md hierarchy as setters: Display,
//!   Headline, Body, Label and Readout, the one place size, weight and
//!   family meet.
//! - [`motion`] — the motion tokens applied: the hover and default color
//!   transition helpers, collapsing to zero under Reduce Motion.
//! - [`fonts`] — the four vendored Inter weights and their asset constants.
//! - [`icons`] — the 44 vendored glyphs with the size-and-tint API.
//! - [`brand`] — the riff equalizer mark shared by the titlebar and tray.
//! - [`ring`] — the focus-ring treatment every widget paints, so a widget
//!   reaches it without naming the shell.
//!
//! The theme crate is a leaf of the frontend: it names no `riff-*` crate,
//! and the app (and later the components crate) reads it through this
//! crate's root. `theme_tokens` is the one `nsh_base`-facing function it
//! exports.

pub mod brand;
pub mod fonts;
pub mod icons;
pub mod motion;
pub mod palette;
pub mod ring;
pub mod tokens;
pub mod type_roles;

pub use palette::{Palette, Variant};

use nsh_core::prelude::*;

/// The theme file, compiled in: riff's palette under shadcn's token names
/// over the nsh defaults, so `nsh_base` controls (menus, dialogs, toasts)
/// sit close to riff. Never the riff palette's store — that is the
/// `Signal<Palette>` in the app's `UiState`.
const THEME_JSON: &str = include_str!("../theme.json");

/// The design tokens the app renders with: `theme.json` over nsh's defaults.
///
/// A `theme.json` that does not parse is logged and falls back to nsh's
/// default tokens instead of panicking: the file is committed beside this
/// crate and a scaffold test parses it, so a failure here is a mistake in
/// the committed file, not runtime input.
///
/// `tokens_of(None)` cannot fail in nsh 0.11.1 (it returns the default
/// theme's tokens), so the `Err` arm here is defensive only.
#[must_use]
pub fn theme_tokens() -> Tokens {
    match nsh_base::tokens_of(Some(THEME_JSON)) {
        Ok(tokens) => tokens,
        Err(e) => {
            tracing::warn!("theme.json did not parse, using nsh defaults: {e}");
            // `tokens_of(None)` cannot fail in nsh 0.11.1; the fallback is
            // defensive only.
            nsh_base::tokens_of(None).unwrap_or_else(|_| Tokens::default())
        }
    }
}
