//! The riff palette on nsh, ported verbatim from the egui design system's
//! store (`crates/riff-gui-theme/src/theme.rs`, frozen during the
//! coexistence window per ADR 0022). Every hex is that file's value; this
//! is a port, not a redesign.
//!
//! The authoritative runtime store is the `Signal<Palette>` in
//! `riff_gui::app`: every riff surface reads
//! `move || palette.get().surface` and so on, which also gives runtime
//! dark/light and High Contrast switching without an nsh theme API
//! (ADR 0004's N2 amendment). `theme.json` only restyles `nsh_base`
//! defaults.
//!
//! The two families and the High Contrast token-set variant keep the
//! source's structure: light derives by rule (surfaces mirror channel-wise,
//! ink flips its faintness order, brand fill is unchanged and brand ink
//! deepens), and High Contrast is a variant over each base, never a third
//! design — brand, status colors and `on_brand` inherit. What High Contrast
//! does re-pick (ADR 0004's 2027-01-01 amendment) is the light-bearing
//! half: the planes are pinned to the family's extreme (pure black, pure
//! white), the ink ladder is stepped to full extremes, the hover wash
//! strengthens, and the hairlines/borders are raised until they clear the
//! 3:1 non-text floor against every plane they sit on.

use nsh_core::color::{Hsla, rgba};

/// `--riff-bg` — `#0e0d0c`, the dark window background.
pub const SURFACE_BG: Hsla = rgba(0x0e0d_0cff).to_hsla();

/// `--riff-surface` — `#161514`, panels and cards.
pub const SURFACE: Hsla = rgba(0x1615_14ff).to_hsla();

/// `--riff-surface-2` — `#1f1d1b`, hover fills and popovers.
pub const SURFACE_2: Hsla = rgba(0x1f1d_1bff).to_hsla();

/// `--riff-surface-3` — `#282521`, raised accents.
pub const SURFACE_3: Hsla = rgba(0x2825_21ff).to_hsla();

/// `--riff-surface-row` — `#121110`, the track/row plane.
pub const SURFACE_ROW: Hsla = rgba(0x1211_10ff).to_hsla();

/// `--riff-ink` — `#ededf0`, primary text on dark.
pub const INK: Hsla = rgba(0xeded_f0ff).to_hsla();

/// `--riff-ink-2` — `#a8a8b4`, secondary text on dark.
pub const INK_2: Hsla = rgba(0xa8a8_b4ff).to_hsla();

/// `--riff-ink-3` — `#8e8e9a`, tertiary/muted text on dark.
pub const INK_3: Hsla = rgba(0x8e8e_9aff).to_hsla();

/// `--riff-row-hover` — `#2a1c0e`, the amber wash under hovered rows.
pub const ROW_HOVER: Hsla = rgba(0x2a1c_0eff).to_hsla();

/// `--riff-line` — `rgba(255, 255, 255, 0.08)` on dark, hairline separators.
pub const LINE: Hsla = rgba(0xffff_ff14).to_hsla();

/// `--riff-border` — `rgba(255, 255, 255, 0.10)` on dark, widget borders.
pub const BORDER: Hsla = rgba(0xffff_ff1a).to_hsla();

/// `--riff-brand-500` — `#f0821e`, the primary brand fill, identical in
/// both families (ADR 0004).
pub const BRAND_500: Hsla = rgba(0xf082_1eff).to_hsla();

/// The light family's brand ink — `#9a3412`, the deep end of the amber
/// family. Light surfaces need a text- and icon-weight brand at 4.5:1, which
/// the fill's `#f0821e` cannot reach on any of them; the dark families keep
/// [`BRAND_500`] because it already clears the floor there.
pub const BRAND_INK_LIGHT: Hsla = rgba(0x9a34_12ff).to_hsla();

/// `--riff-brand-400` — `#ffb833`, the brand gradient's light end.
pub const BRAND_400: Hsla = rgba(0xffb8_33ff).to_hsla();

/// The brand gradient's stops in paint order: the light rung first, the
/// primary second. Both stops are plain consts, not [`Palette`] slots, on
/// the source's argument: the brand fill is family-invariant, so a
/// per-family slot for it would be a lie.
pub const BRAND_GRADIENT: [Hsla; 2] = [BRAND_400, BRAND_500];

/// `--riff-state-success` — `#22c55e`, the dark families' success.
pub const STATE_SUCCESS: Hsla = rgba(0x22c5_5eff).to_hsla();

/// The light family's `--riff-state-success` — `#15803d`, the deep end of
/// the same green. The bright [`STATE_SUCCESS`] reads 1.75:1 on the light
/// toast plane (`#e0e2e4`), under the 3:1 floor for non-text marks, so the
/// light family darkens the hue instead of mirroring it.
pub const STATE_SUCCESS_LIGHT: Hsla = rgba(0x1580_3dff).to_hsla();

/// `--riff-state-warning` — `#eab308` on dark.
pub const STATE_WARNING: Hsla = rgba(0xeab3_08ff).to_hsla();

/// The dark family's `--riff-state-error` — `#ff5252`.
pub const STATE_ERROR: Hsla = rgba(0xff52_52ff).to_hsla();

/// `--riff-state-info` — `#3b82f6`, the dark families' info.
pub const STATE_INFO: Hsla = rgba(0x3b82_f6ff).to_hsla();

/// The light family's `--riff-state-info` — `#1d4ed8`, the deep end of the
/// same blue. The bright [`STATE_INFO`] reads 2.83:1 on the light toast
/// plane (`#e0e2e4`), under the 3:1 floor for non-text marks, so the light
/// family darkens the hue instead of mirroring it.
pub const STATE_INFO_LIGHT: Hsla = rgba(0x1d4e_d8ff).to_hsla();

/// The dark family's keyboard-focus ring — `#a78bfa`, a violet no other
/// token wears.
pub const FOCUS_RING: Hsla = rgba(0xa78b_faff).to_hsla();

/// The High Contrast focus ring on the dark family — `#ffd700`, the bright
/// gold that reads as keyboard focus on a dark surface.
pub const HC_FOCUS_RING: Hsla = rgba(0xffd7_00ff).to_hsla();

/// The High Contrast focus ring on the light family — `#7a5f00`, the deep
/// gold; the bright one reads 1.01:1 against a light panel.
pub const HC_FOCUS_RING_LIGHT: Hsla = rgba(0x7a5f_00ff).to_hsla();

/// The dark families' finding ink — `#d9a29a`, the warm bone-tinted
/// red-grey that paints a Fidelity finding's value and its rail marker: a
/// library fact that disagrees with itself, not an error or a warning and
/// never the brand, so it wears a hue no other token claims.
pub const FINDING_INK: Hsla = rgba(0xd9a2_9aff).to_hsla();

/// The light family's finding ink — `#8c3a45`, the cool counterpart of
/// [`FINDING_INK`], deepened like [`BRAND_INK_LIGHT`] so the finding value
/// clears the 4.5:1 text floor on the light planes.
pub const FINDING_INK_LIGHT: Hsla = rgba(0x8c3a_45ff).to_hsla();

/// The High Contrast finding ink on the dark family — `#ffe2dc`, the pale
/// end of the same warm red, pinned to the extreme like the HC ink.
pub const HC_FINDING_INK: Hsla = rgba(0xffe2_dcff).to_hsla();

/// The High Contrast finding ink on the light family — `#5c1020`, the deep
/// end of the same red, pinned to the extreme like the HC ink.
pub const HC_FINDING_INK_LIGHT: Hsla = rgba(0x5c10_20ff).to_hsla();

/// High Contrast dark's window background — pure `#000000`. The variant
/// breaks the Warm Black Rule on purpose (ADR 0004's 2027-01-01
/// amendment): the planes are pinned to the extremes so the ink ladder and
/// the boundaries have the widest range the display can give them.
pub const HC_SURFACE_BG: Hsla = rgba(0x0000_00ff).to_hsla();

/// High Contrast dark's track/row plane — `#0f0e0d`, the closest step above
/// the pure-black window that stays warm.
pub const HC_SURFACE_ROW: Hsla = rgba(0x0f0e_0dff).to_hsla();

/// High Contrast dark's panel/card fill — `#171615`.
pub const HC_SURFACE: Hsla = rgba(0x1716_15ff).to_hsla();

/// High Contrast dark's hover fills and popovers — `#22201d`.
pub const HC_SURFACE_2: Hsla = rgba(0x2220_1dff).to_hsla();

/// High Contrast dark's raised accents and selection band — `#2e2a26`.
pub const HC_SURFACE_3: Hsla = rgba(0x2e2a_26ff).to_hsla();

/// High Contrast dark's hover wash — brand amber at 23% over the row plane.
/// Stronger than the base wash so hover reads at a glance, capped by the
/// brand-ink text floor the hovered row must still clear.
pub const HC_ROW_HOVER: Hsla = rgba(0xf082_1e3a).to_hsla();

/// High Contrast dark's primary ink — pure `#ffffff`.
pub const HC_INK: Hsla = rgba(0xffff_ffff).to_hsla();

/// High Contrast dark's secondary ink — `#e0e0e6`.
pub const HC_INK_2: Hsla = rgba(0xe0e0_e6ff).to_hsla();

/// High Contrast dark's tertiary ink — `#c2c2cc`, raised from the base's
/// Smoke until metadata and hints clear 7:1 on every plane.
pub const HC_INK_3: Hsla = rgba(0xc2c2_ccff).to_hsla();

/// High Contrast dark's hairlines — white at 46%, the first lift that keeps
/// a separator over 3:1 even on the raised selection band.
pub const HC_LINE: Hsla = rgba(0xffff_ff75).to_hsla();

/// High Contrast dark's widget borders — white at 60%.
pub const HC_BORDER: Hsla = rgba(0xffff_ff99).to_hsla();

/// High Contrast light's window background — pure `#ffffff`, the cold
/// counterpart of [`HC_SURFACE_BG`].
pub const HC_SURFACE_BG_LIGHT: Hsla = rgba(0xffff_ffff).to_hsla();

/// High Contrast light's track/row plane — `#f7f8fa`.
pub const HC_SURFACE_ROW_LIGHT: Hsla = rgba(0xf7f8_faff).to_hsla();

/// High Contrast light's panel/card fill — `#eff1f3`.
pub const HC_SURFACE_LIGHT: Hsla = rgba(0xeff1_f3ff).to_hsla();

/// High Contrast light's hover fills and popovers — `#e4e7ea`.
pub const HC_SURFACE_2_LIGHT: Hsla = rgba(0xe4e7_eaff).to_hsla();

/// High Contrast light's raised accents and selection band — `#d8dde2`.
pub const HC_SURFACE_3_LIGHT: Hsla = rgba(0xd8dd_e2ff).to_hsla();

/// High Contrast light's hover wash — brand amber at 36% over the row
/// plane, the counterpart of [`HC_ROW_HOVER`].
pub const HC_ROW_HOVER_LIGHT: Hsla = rgba(0xf082_1e5c).to_hsla();

/// High Contrast light's primary ink — pure `#000000`.
pub const HC_INK_LIGHT: Hsla = rgba(0x0000_00ff).to_hsla();

/// High Contrast light's secondary ink — `#1a1a1a`.
pub const HC_INK_2_LIGHT: Hsla = rgba(0x1a1a_1aff).to_hsla();

/// High Contrast light's tertiary ink — `#333333`, raised from the base's
/// muted grey until it clears 7:1 on every plane.
pub const HC_INK_3_LIGHT: Hsla = rgba(0x3333_33ff).to_hsla();

/// High Contrast light's hairlines — black at 46%.
pub const HC_LINE_LIGHT: Hsla = rgba(0x0000_0075).to_hsla();

/// High Contrast light's widget borders — black at 60%.
pub const HC_BORDER_LIGHT: Hsla = rgba(0x0000_0099).to_hsla();

/// Which of the four token sets is active. The switch axis the debug
/// fixture's controls write and the palette signal resolves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Variant {
    /// The dark family, the app's opening look.
    Dark,
    /// The light family.
    Light,
    /// High Contrast over dark.
    HighContrastDark,
    /// High Contrast over light.
    HighContrastLight,
}

impl Variant {
    /// Every variant, in switcher order.
    pub const ALL: [Variant; 4] = [
        Variant::Dark,
        Variant::Light,
        Variant::HighContrastDark,
        Variant::HighContrastLight,
    ];

    /// The name the switcher labels and the screenshot filenames carry.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Variant::Dark => "dark",
            Variant::Light => "light",
            Variant::HighContrastDark => "high-contrast dark",
            Variant::HighContrastLight => "high-contrast light",
        }
    }
}

/// The semantic color set a themed surface reads from: every themed surface
/// reads its colors from an instance of this struct, never from the flat
/// constants, so switching the signal re-themes everything at once
/// (ADR 0004). All fields are colors; Reduce Motion is a separate flag, not
/// a color, and lives with the motion tokens in
/// `crate::tokens`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// `true` for the dark family, `false` for light.
    pub dark: bool,
    /// Whether this set is the High Contrast variant of its base.
    pub high_contrast: bool,
    /// Window background (`--riff-bg`).
    pub background: Hsla,
    /// Track/row plane, below the card plane (`--riff-surface-row`).
    pub surface_row: Hsla,
    /// Panel/card fill (`--riff-surface`).
    pub surface: Hsla,
    /// Hover fills and popovers (`--riff-surface-2`).
    pub surface_2: Hsla,
    /// Raised accents (`--riff-surface-3`).
    pub surface_3: Hsla,
    /// Amber wash painted under hovered rows (`--riff-row-hover`).
    pub row_hover: Hsla,
    /// Primary text (`--riff-ink`).
    pub ink: Hsla,
    /// Secondary text (`--riff-ink-2`).
    pub ink_2: Hsla,
    /// Tertiary/muted text (`--riff-ink-3`).
    pub ink_3: Hsla,
    /// Hairline separators (`--riff-line`).
    pub line: Hsla,
    /// Widget borders (`--riff-border`).
    pub border: Hsla,
    /// Primary brand fill (`--riff-primary`, brand-500 in both palettes).
    /// Fills that carry `on_brand` text, and the switch's on track, read
    /// this slot; text, icons and rails read [`Self::brand_ink`].
    pub brand_primary: Hsla,
    /// Text, icon and rail brand (`--riff-brand-ink`): [`BRAND_500`] on the
    /// dark families, [`BRAND_INK_LIGHT`] on the light ones, so a brand
    /// wordmark, playing title, radio or rail clears WCAG AA in both.
    pub brand_ink: Hsla,
    /// Text painted on brand fills (`--riff-primary-foreground`).
    pub on_brand: Hsla,
    /// Success status (`--riff-state-success`) — [`STATE_SUCCESS`] on dark,
    /// [`STATE_SUCCESS_LIGHT`] on light, because this slot paints marks on
    /// the light planes and the bright green misses their 3:1 mark floor.
    pub success: Hsla,
    /// Warning status — [`STATE_WARNING`] on dark, the deep amber end
    /// (`#854d0e`) on light, because this slot paints text.
    pub warning: Hsla,
    /// Error/destructive status — [`STATE_ERROR`] on dark, its deep end
    /// (`#991b1b`) on light, because this slot paints text.
    pub error: Hsla,
    /// Info status (`--riff-state-info`) — [`STATE_INFO`] on dark,
    /// [`STATE_INFO_LIGHT`] on light, for the same mark-floor reason as
    /// [`Self::success`].
    pub info: Hsla,
    /// Keyboard-focus/selection ring: [`FOCUS_RING`] on dark, a deeper
    /// violet on light, and the High Contrast golds in both High Contrast
    /// variants. Never the brand amber.
    pub focus_ring: Hsla,
    /// The Fidelity findings' ink — finding values and rail markers for
    /// library facts that disagree with themselves (two sources answering
    /// one question differently). A finding is not [`Self::error`] or
    /// [`Self::warning`] and never the brand: it is its own fourth ink
    /// rung, so a disagreement never reads as a failure state.
    pub finding_ink: Hsla,
}

impl Palette {
    /// The dark palette: the ported source's surfaces, brand and `ink`, with
    /// the muted ink rungs, `warning`, `error` and `focus_ring` lifted off
    /// their extracted values, exactly as the egui store ships them.
    #[must_use]
    pub const fn dark() -> Self {
        Self {
            dark: true,
            high_contrast: false,
            background: SURFACE_BG,
            surface_row: SURFACE_ROW,
            surface: SURFACE,
            surface_2: SURFACE_2,
            surface_3: SURFACE_3,
            row_hover: ROW_HOVER,
            ink: INK,
            ink_2: INK_2,
            ink_3: INK_3,
            line: LINE,
            border: BORDER,
            brand_primary: BRAND_500,
            brand_ink: BRAND_500,
            on_brand: SURFACE_BG,
            success: STATE_SUCCESS,
            warning: STATE_WARNING,
            error: STATE_ERROR,
            info: STATE_INFO,
            focus_ring: FOCUS_RING,
            finding_ink: FINDING_INK,
        }
    }

    /// The light palette derived by rule per ADR 0004, with the source's
    /// chosen exceptions: surfaces mirror channel-wise (the warm cast flips
    /// to cool), ink flips its faintness order, lines flip white to black at
    /// unchanged alphas, brand fill is untouched, brand ink deepens, and the
    /// muted ink rungs and the status colors are chosen against the light
    /// surfaces directly because each of them carries text or a mark there.
    #[must_use]
    pub const fn light() -> Self {
        Self {
            dark: false,
            high_contrast: false,
            // Channel-wise mirrors of the dark surfaces (#0e0d0c -> #f1f2f3,
            // #282521 -> #d7dade), so the separation survives the flip.
            background: rgba(0xf1f2_f3ff).to_hsla(),
            surface_row: rgba(0xedee_efff).to_hsla(),
            surface: rgba(0xe9ea_ebff).to_hsla(),
            surface_2: rgba(0xe0e2_e4ff).to_hsla(),
            surface_3: rgba(0xd7da_deff).to_hsla(),
            // The wash is brand-derived, so it is NOT mirrored (that would
            // turn it blue): brand-500 at the ~9% coverage the dark wash
            // reads over its surface (24/255).
            row_hover: rgba(0xf082_1e18).to_hsla(),
            // Mirrored ink ladder (#ededf0 -> #12120f). The two muted rungs
            // are the exception to the mirror rule: light surfaces need
            // darker text, not merely inverted text, so they are chosen
            // against the light surfaces directly at the same AA floor.
            ink: rgba(0x1212_0fff).to_hsla(),
            ink_2: rgba(0x4747_40ff).to_hsla(),
            ink_3: rgba(0x5e5e_55ff).to_hsla(),
            // Black-based lines at the dark alphas (20 / 26).
            line: rgba(0x0000_0014).to_hsla(),
            border: rgba(0x0000_001a).to_hsla(),
            brand_primary: BRAND_500,
            // The fill stays family-invariant; the ink deepens because a
            // wordmark or playing title in #f0821e reads under 3:1 here.
            brand_ink: BRAND_INK_LIGHT,
            on_brand: SURFACE_BG,
            // Status marks paint on the light planes at 3:1; the bright
            // green reads 1.75:1 on the toast plane, so light wears the
            // deep end of the same hue.
            success: STATE_SUCCESS_LIGHT,
            // Warning carries text, and bright yellow on a light panel reads
            // at 1.25:1, so light wears the deep amber end of the same hue.
            warning: rgba(0x854d_0eff).to_hsla(),
            // Error carries text for the same reason, so light wears the
            // deep end of the same red.
            error: rgba(0x991b_1bff).to_hsla(),
            // The bright blue reads 2.83:1 on the same plane, under the
            // same non-text floor, so the info mark deepens too.
            info: STATE_INFO_LIGHT,
            // Violet again rather than the dark family's lavender: the ring
            // needs 3:1 against the surfaces it sits on.
            focus_ring: rgba(0x6d28_d9ff).to_hsla(),
            // The finding ink is another text-carrying exception chosen
            // against the light planes directly, not mirrored: the dark
            // rung's warm wash would fall under the text floor here.
            finding_ink: FINDING_INK_LIGHT,
        }
    }

    /// The High Contrast token-set variant over this base palette
    /// (ADR 0004): planes pinned to the family's extreme, the whole ink
    /// ladder stepped to full extremes, the hover wash strengthened, the
    /// hairlines and borders raised until they clear 3:1 on every plane,
    /// and the focus ring and finding ink swapped to their High Contrast
    /// rungs. Brand fill and ink, `on_brand` and the status colors inherit
    /// the base, so each variant stays recognizably its own design.
    ///
    /// Only six slots changed before this and all six were near-invisible
    /// (the surfaces — most of the screen — and `ink_3` never moved), which
    /// made the variant indistinguishable from its base.
    #[must_use]
    pub fn high_contrast(self) -> Self {
        let mut variant = self;
        variant.high_contrast = true;
        if self.dark {
            variant.background = HC_SURFACE_BG;
            variant.surface_row = HC_SURFACE_ROW;
            variant.surface = HC_SURFACE;
            variant.surface_2 = HC_SURFACE_2;
            variant.surface_3 = HC_SURFACE_3;
            variant.row_hover = HC_ROW_HOVER;
            variant.ink = HC_INK;
            variant.ink_2 = HC_INK_2;
            variant.ink_3 = HC_INK_3;
            variant.line = HC_LINE;
            variant.border = HC_BORDER;
            variant.focus_ring = HC_FOCUS_RING;
            variant.finding_ink = HC_FINDING_INK;
        } else {
            variant.background = HC_SURFACE_BG_LIGHT;
            variant.surface_row = HC_SURFACE_ROW_LIGHT;
            variant.surface = HC_SURFACE_LIGHT;
            variant.surface_2 = HC_SURFACE_2_LIGHT;
            variant.surface_3 = HC_SURFACE_3_LIGHT;
            variant.row_hover = HC_ROW_HOVER_LIGHT;
            variant.ink = HC_INK_LIGHT;
            variant.ink_2 = HC_INK_2_LIGHT;
            variant.ink_3 = HC_INK_3_LIGHT;
            variant.line = HC_LINE_LIGHT;
            variant.border = HC_BORDER_LIGHT;
            variant.focus_ring = HC_FOCUS_RING_LIGHT;
            variant.finding_ink = HC_FINDING_INK_LIGHT;
        }
        variant
    }

    /// Resolve the active [`Palette`] for a [`Variant`]: the base family per
    /// ADR 0004 with High Contrast applied as a token-set variant over it,
    /// never a third design. The single resolution path the palette signal's
    /// switcher writes through.
    #[must_use]
    pub fn of(variant: Variant) -> Self {
        match variant {
            Variant::Dark => Self::dark(),
            Variant::Light => Self::light(),
            Variant::HighContrastDark => Self::dark().high_contrast(),
            Variant::HighContrastLight => Self::light().high_contrast(),
        }
    }
}

// The module-level constructors every consumer outside this crate calls.
//
// `Palette` construction is confined to this crate by the `[[authority]]`
// entry in `strata.toml`: `Palette::dark()`, `Palette::light()`,
// `Palette::of(..)`, `Palette::high_contrast(..)` and `Palette { .. }` fail
// the architecture gate in any other crate. A dependent reaches the same
// values through these free functions, so the store keeps one authority
// and the call sites stay plain paths.

/// The dark [`Palette`]: the opening look.
///
/// The module-level form of [`Palette::dark`] for callers outside this
/// crate, which may not construct a `Palette` themselves.
#[must_use]
pub const fn dark() -> Palette {
    Palette::dark()
}

/// The light [`Palette`] derived by rule.
///
/// The module-level form of [`Palette::light`] for callers outside this
/// crate, which may not construct a `Palette` themselves.
#[must_use]
pub const fn light() -> Palette {
    Palette::light()
}

/// The High Contrast token-set variant over `palette`.
///
/// The module-level form of [`Palette::high_contrast`] for callers outside
/// this crate, which may not construct a `Palette` themselves. Takes the
/// base by reference because `Palette` is 20 color slots (clippy's
/// `large_types_passed_by_value`); the result is still `Copy`.
#[must_use]
pub fn high_contrast(palette: &Palette) -> Palette {
    (*palette).high_contrast()
}

/// The active [`Palette`] for a [`Variant`].
///
/// The module-level form of [`Palette::of`] for callers outside this crate,
/// which may not construct a `Palette` themselves.
#[must_use]
pub fn of(variant: Variant) -> Palette {
    Palette::of(variant)
}

/// The monochrome level legend's ramp stops, floor to full scale: eight
/// evenly spaced [`spectrogram_ramp`] inputs for the legend swatches.
pub const SPECTROGRAM_LEGEND_STOPS: [u8; 8] = [0, 36, 73, 109, 146, 182, 219, 255];

/// The Fidelity spectrogram's monochrome ink ramp: `0` is [`Palette::surface_2`]
/// (the quiet floor) and `255` is [`Palette::ink`] (full scale), interpolated
/// linearly per RGB channel so the data area stays neutral in every appearance
/// mode and High Contrast variant. Returns straight RGBA bytes for
/// [`nsh_core::element::ImageSrc::rgba`].
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the interpolated channel is clamped to 0..=255 before the cast"
)]
pub fn spectrogram_ramp(palette: &Palette, value: u8) -> [u8; 4] {
    let t = f32::from(value) / 255.0;
    let low = palette.surface_2.to_rgb();
    let high = palette.ink.to_rgb();
    let channel =
        |a: f32, b: f32| -> u8 { ((a + (b - a) * t) * 255.0).round().clamp(0.0, 255.0) as u8 };
    [
        channel(low.r, high.r),
        channel(low.g, high.g),
        channel(low.b, high.b),
        255,
    ]
}

/// [`spectrogram_ramp`] as an [`Hsla`] for the legend swatches, so the
/// legend and the image pixels read the same ramp rule.
#[must_use]
pub fn spectrogram_ink(palette: &Palette, value: u8) -> Hsla {
    let [r, g, b, a] = spectrogram_ramp(palette, value);
    Hsla::from(nsh_core::color::Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: f32::from(a) / 255.0,
    })
}
