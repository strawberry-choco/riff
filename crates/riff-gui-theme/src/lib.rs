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
//! - [`fonts`] — the vendored IBM Plex Sans weights, the four regional CJK
//!   extensions, and the locale stack selector.
//! - [`icons`] — the 44 vendored glyphs with the size-and-tint API.
//! - [`brand`] — the riff equalizer mark shared by the titlebar and tray.
//! - [`ring`] — the focus-ring treatment every widget paints, so a widget
//!   reaches it without naming the shell.
//!
//! The theme crate is a leaf of the frontend: it names no `riff-*` crate,
//! and the app (and later the components crate) reads it through this
//! crate's root. `theme_tokens` and its locale-aware sibling
//! `theme_tokens_for_locale` are the `nsh_base`-facing functions it exports.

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

/// The design tokens the app renders with: `theme.json` over nsh's defaults,
/// with the Latin-only default font stack.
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
    theme_tokens_for_locale("")
}

/// The design tokens for `locale`: the same theme file with `font-sans` set to
/// that locale's IBM Plex Sans stack. `nsh_base` controls inherit the stack
/// while riff's own type roles read [`fonts::ui_family`] directly.
///
/// Called when the app applies a language, so the default font and the type
/// roles agree on the regional CJK face.
#[must_use]
pub fn theme_tokens_for_locale(locale: &str) -> Tokens {
    let family = fonts::ui_family_for_locale(locale);
    let theme_json = THEME_JSON.replace(
        "\"font-sans\": \"IBM Plex Sans\"",
        &format!("\"font-sans\": \"{family}\""),
    );
    match nsh_base::tokens_of(Some(theme_json.as_str())) {
        Ok(tokens) => tokens,
        Err(e) => {
            tracing::warn!("theme.json did not parse, using nsh defaults: {e}");
            // `tokens_of(None)` cannot fail in nsh 0.11.1; the fallback is
            // defensive only.
            nsh_base::tokens_of(None).unwrap_or_else(|_| Tokens::default())
        }
    }
}
