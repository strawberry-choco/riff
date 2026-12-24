//! The type roles, nsh-style: the DESIGN.md hierarchy named as setters, and
//! the one place the text scale's sizes, weights and families meet.
//!
//! Every text tier in the app is one of these roles — Display, Headline,
//! Body, Label, `LabelStrong` and Readout — and a view applies the role
//! instead of naming a size (`text_xl()`), a weight or a family. The role
//! is the size + weight + family as one contract; colour stays contextual
//! at the call site, because a role has no colour. The wordmark is the
//! one text the roles do not cover: 18 px is outside the four-step scale
//! on purpose (DESIGN.md's `title`), so [`TypeRole::role_wordmark`] owns
//! it.
//!
//! The line heights are the framework presets' own (**xs** 16, **sm** 20,
//! **xl** 28, **3xl** 36), restated so the role keeps nsh's rhythmic
//! multiples without riding a size class. A view that needs a size nsh
//! presets no role for (nothing does today) must ask for a new role; the
//! token sweep bans raw preset classes and raw weight/family setters
//! everywhere but the store and the fixture. `text_size` stays legal as
//! the explicit glyph escape hatch (the cover placeholder and the playing
//! marker draw with it).
//!
//! The trait is blanket-implemented over every [`Styled`] element, so the
//! roles chain exactly where `text_xs()` used to:
//! `text(..).role_headline().text_color(..)`.

use std::sync::LazyLock;

use nsh_core::element::{FontWeight, Styled, measure_text};
use nsh_core::{LineHeight, geometry::px};

use super::fonts::{INTER_FAMILY, MONO_FAMILY, WEIGHT_MEDIUM, WEIGHT_REGULAR, WEIGHT_SEMIBOLD};
use super::tokens;

/// The DESIGN.md hierarchy as setters: size, weight and family in one role.
///
/// The `role_` prefix keeps the names off the element's own method surface
/// — a `.label(..)` accessibility setter exists on every interactive
/// element, so a bare `Label` role would have collided with it.
pub trait TypeRole: Styled {
    /// The `Display` role: 30 px `SemiBold` Inter at 36 px lines — the Now
    /// Playing title, once per screen.
    #[must_use]
    fn role_display(self) -> Self {
        role(self, tokens::TEXT_3XL, WEIGHT_SEMIBOLD, INTER_FAMILY, 36.0)
    }

    /// The `Headline` role: 20 px `SemiBold` Inter at 28 px lines — the
    /// current screen or panel title: settings, a playlist, a smart list,
    /// the editor, the inspector. One per view, after the amendment that
    /// widens DESIGN.md's settings-only Headline to every screen title.
    #[must_use]
    fn role_headline(self) -> Self {
        role(self, tokens::TEXT_XL, WEIGHT_SEMIBOLD, INTER_FAMILY, 28.0)
    }

    /// The `Body` role: 14 px `Regular` Inter at 20 px lines — the
    /// workhorse.
    #[must_use]
    fn role_body(self) -> Self {
        role(self, tokens::TEXT_SM, WEIGHT_REGULAR, INTER_FAMILY, 20.0)
    }

    /// The `Label` role: 12 px `Regular` Inter at 16 px lines — metadata and
    /// structure: durations, counts, readouts, section headers, hints.
    #[must_use]
    fn role_label(self) -> Self {
        role(self, tokens::TEXT_XS, WEIGHT_REGULAR, INTER_FAMILY, 16.0)
    }

    /// The `LabelStrong` role: 12 px `Medium` Inter at 16 px lines — a card
    /// heading. DESIGN.md names it as Label's Medium variant.
    #[must_use]
    fn role_label_strong(self) -> Self {
        role(self, tokens::TEXT_XS, WEIGHT_MEDIUM, INTER_FAMILY, 16.0)
    }

    /// The `Readout` role: 12 px `Regular` monospace at 16 px lines — clocks
    /// and queue position, tabular by nature.
    #[must_use]
    fn role_readout(self) -> Self {
        role(self, tokens::TEXT_XS, WEIGHT_REGULAR, MONO_FAMILY, 16.0)
    }

    /// The `Title` logotype: 18 px `SemiBold` Inter — the `riff` wordmark
    /// and nothing else. Its line height stays `normal`: the brand cluster
    /// sits in a 56 px titlebar beside an 18 x 20 mark, and the framework's
    /// natural leading is what the wordmark always had.
    #[must_use]
    fn role_wordmark(self) -> Self {
        self.text_size(px(tokens::LOGOTYPE_SIZE))
            .line_height(LineHeight::Normal)
            .font_weight(WEIGHT_SEMIBOLD)
            .font_family(INTER_FAMILY)
    }
}

impl<T: Styled> TypeRole for T {}

/// One role's contract: size, weight, family, line height. The values are
/// the framework presets' own (a role must not drift from what nsh computes
/// for the same size); `font_family` is explicit so `body` text on a
/// surface that inherits the monospace family (a readout's parent) cannot
/// render in the wrong voice.
fn role<S: Styled>(
    element: S,
    size: f32,
    weight: FontWeight,
    family: &'static str,
    line: f32,
) -> S {
    element
        .text_size(px(size))
        .line_height(LineHeight::Points(px(line)))
        .font_weight(weight)
        .font_family(family)
}

/// The CSS `font` shorthand [`TypeRole::role_label_strong`] lays text out
/// with, cached for measuring label-strong text at the call site.
fn label_strong_font() -> &'static str {
    static FONT: LazyLock<String> =
        LazyLock::new(|| format!("{} {}px {}", WEIGHT_MEDIUM.0, tokens::TEXT_XS, INTER_FAMILY));
    FONT.as_str()
}

/// The natural single-line width of `text` in the `LabelStrong` role, in
/// points.
pub(crate) fn label_strong_width(text: &str) -> f32 {
    measure_text(label_strong_font(), text).0
}
