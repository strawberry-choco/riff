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
//! - [`mod@tokens`] — the type scale, radii, spacing, motion durations, chrome
//!   dimensions and the menu/window shadows.
//! - [`type_roles`] — the DESIGN.md hierarchy as setters: Display,
//!   Headline, Body, Label and Readout, the one place size, weight and
//!   family meet.
//! - [`mod@motion`] — the motion tokens applied: the hover and default color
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
//! crate's root. `theme_tokens`, `theme_tokens_for_locale` and
//! `theme_tokens_for_variant` are the `nsh_base`-facing functions it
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

/// The file path a shipped asset was built from: `Some` in development and
/// test builds, `None` in packaged release builds — the same contract as
/// `nsh_core::__asset_source!`, which accepts only a literal and so cannot
/// carry `concat!(env!("CARGO_MANIFEST_DIR"), ...)`. `assets!()` emits the
/// absolute path and `nsh run`/`nsh package` open the source directly.
#[cfg(any(test, debug_assertions))]
#[allow(
    clippy::unnecessary_wraps,
    reason = "this cfg arm is always Some; the paired release arm returns None, so the contract is Option"
)]
const fn asset_source(path: &'static str) -> Option<&'static str> {
    Some(path)
}

#[cfg(not(any(test, debug_assertions)))]
const fn asset_source(_path: &'static str) -> Option<&'static str> {
    None
}

/// The theme crate's two license files, published under the crate's asset
/// namespace so every package shape carries them beside the binary.
///
/// The theme's ~38 MB of vendored TTFs and icons are compiled into the binary
/// through `include_bytes!`/`asset!` already, so `assets!()` here would also
/// list all of them and double the font weight in every package copy. This
/// const therefore hand-lists only the IBM Plex Sans OFL and Lucide ISC
/// notices — the two files that were silently dropped from packages when the
/// theme crate was extracted. Each source is the absolute path
/// `<CARGO_MANIFEST_DIR>/assets/<rel>`, mirroring `assets!()`, so `nsh run`
/// and `nsh package` can open it regardless of their working directory; it is
/// `None` in a packaged release build.
pub const LICENSE_ASSETS: &[nsh_core::element::AssetFile] = &[
    nsh_core::element::AssetFile {
        uri: "asset:/@riff-gui-theme/fonts/IBMPlexSans-LICENSE-OFL.txt",
        source: asset_source(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/assets/fonts/IBMPlexSans-LICENSE-OFL.txt"
        )),
        kind: nsh_core::element::AssetKind::File,
    },
    nsh_core::element::AssetFile {
        uri: "asset:/@riff-gui-theme/icons/LICENSE-Lucide.txt",
        source: asset_source(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/assets/icons/LICENSE-Lucide.txt"
        )),
        kind: nsh_core::element::AssetKind::File,
    },
];

/// The theme file, compiled in: riff's palette under shadcn's token names
/// over the nsh defaults, so `nsh_base` controls (menus, dialogs, toasts)
/// sit close to riff. Never the riff palette's store — that is the
/// `Signal<Palette>` in the app's `UiState`.
const THEME_JSON: &str = include_str!("../theme.json");

/// The High Contrast variant of [`THEME_JSON`], compiled in: the same token
/// names carrying the High Contrast Light values under `light` and the High
/// Contrast Dark values under `dark`, so `nsh_base` controls follow the
/// active High Contrast variant whichever appearance the platform reports.
const THEME_HC_JSON: &str = include_str!("../theme-high-contrast.json");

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
    tokens_from(THEME_JSON, locale)
}

/// The design tokens for `locale` in `variant`: the base theme for `Dark`
/// and `Light`, and the High Contrast theme for `HighContrastDark` and
/// `HighContrastLight`. The High Contrast file carries both appearance maps
/// at once — its `light` map holds the High Contrast Light tokens and its
/// `dark` map the High Contrast Dark ones — so `nsh_base` controls match
/// whichever appearance the app has handed the platform.
#[must_use]
pub fn theme_tokens_for_variant(variant: Variant, locale: &str) -> Tokens {
    let json = match variant {
        Variant::Dark | Variant::Light => THEME_JSON,
        Variant::HighContrastDark | Variant::HighContrastLight => THEME_HC_JSON,
    };
    tokens_from(json, locale)
}

/// `json` with its `font-sans` set to `locale`'s IBM Plex Sans stack over
/// nsh's defaults. The parse-failure fallback is defensive only, as on
/// [`theme_tokens`].
fn tokens_from(json: &str, locale: &str) -> Tokens {
    let family = fonts::ui_family_for_locale(locale);
    let theme_json = json.replace(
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
