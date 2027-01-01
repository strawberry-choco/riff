# Dual-Theme Tokens Despite a Dark-Only Design Source

**Status**: Accepted
**Date**: 2026-08-22

The redesign mockups define only a dark palette, but riff already persists a theme and the redesign's own Settings page promises a High contrast toggle. We keep light + dark: Phase 0 builds the token system around two palettes — dark tokens straight from the design's `colors_and_type.css` token sheet, light derived by rule (surfaces invert, ink flips, brand amber unchanged) — with High Contrast as a token-set variant over each base, not a third design. That CSS sheet is an external mockup artifact: it was never vendored into this repository, so the extracted hexes live only in the token module named below, and the sheet itself cannot be read back as evidence. Deciding this before Phase 0 closes matters because retrofitting a second palette onto single-palette token constants would touch every themed surface.

## Considered Options

- **Dark-only, drop theme switching**: matches the design source but silently deletes an existing persisted preference and strands the High contrast toggle.
- **Author a fresh light palette against the mockups**: best fidelity, but blocks Phase 0 on new design work.
- **Two palettes with a derived light set (chosen)**: keeps the existing feature; light-theme fidelity is consciously approximate until someone designs it properly.

## Consequences

- The token store is `crates/riff-gui/src/ui/theme.rs`, and it is both the store and the read source: every color, radius, type size, spacing step and component dimension ships there, and view code reads it from there. The rule is enforced, not just written down — see Design tokens in `docs/engineering/coding-standards.md`.
- Every color in view code must come from the active palette's tokens, not from a flat constant list; "zero hardcoded colors" in the Phase 0 acceptance applies per palette.
- The derived light palette is known-imperfect; visual-parity golden images are authored against the dark palette.
- High Contrast ships as variant token sets over each base, so its cost scales with palette count.

## Amendment — 2026-09-19 (token authority and AA contrast)

The decision above stands: two palettes, High Contrast as a variant, dark as the
designed family. Three of its details no longer describe the code, so they are
recorded here rather than edited out of the record:

- **Some dark tokens are no longer the mockup's hexes.** Several dark tokens were
  lifted off the sheet so muted text and status colors clear WCAG 2.1 AA on the
  fills they paint; the exact ratios are asserted by the contrast test rather than
  recorded here. `warning` stopped aliasing `brand_primary`, and the focus ring became its
  own token instead of the brand's (design-handoff review P1-9 and P2-17). "Dark tokens
  straight from the sheet" now means: the sheet, minus the values a contrast floor
  overrode.
- **The light mirror does not hold for text.** Light's muted ink rungs and its
  `warning`/`error`/`focus_ring` are chosen against the light surfaces, not channel-wise
  flipped from dark. This narrows the "derived by rule" claim to surfaces, lines and `ink`.
- **`error` is the one token that had to be re-picked in both families, because
  no single red serves both.** Every other overridden value needed one family
  lifted; this one needed two, pulled opposite ways. The shared mockup red does not clear
  the floor on a light panel, so dark wears the bright end of the red ramp and light the
  deep end — the same two-ended arrangement `warning` already makes for amber, arrived at
  from the other direction. The destructive ghost button's hover wash is that same token at
  the mockup's 10%, so it moved with it. The light palette's own doc comment, which
  claimed status colors were untouched, now says what is true instead: the two status
  slots that carry text are chosen per family, and the two that are only ever an 8 px
  readiness dot (`success`, `info`) still inherit unchanged.
- **Contrast is now checked, not assumed.** A computed WCAG 2.1 contrast test in
  `tests/ui_tests.rs` holds every text token at 4.5:1 on the fills it paints on
  and every ring at 3:1.

## Amendment — 2026-09-27 (row plane and family-split effect strength)

The decision above stands, and token authority did not move: `theme.rs` is still
the only store and the only read source. Two additions do change what the token
set *contains*, so they are recorded here.

- **The surface ramp gained a step, between the background and the card plane.**
  `surface_row` is the field a list of rows is painted on. The mockup draws that
  plane darker than its own cards; the four-step ramp had no slot for it, so
  idle rows painted nothing and the pane behind them showed straight through.
  It is a ramp step like any other — channel-wise mirrored into light, and
  inherited unchanged by High Contrast, which re-picks no surface. The mockup's
  own row hex was **not** adopted: read against the ramp it is lighter than
  `surface`, so it would have inverted the very slot it populates. The adopted
  value splits the existing background→surface step in half rather than opening
  a new cadence, which is why no previously-pinned step moved. The practical
  consequence: the contrast test's fill list went from five entries to seven,
  because a row is now a fill that text can land on and the hover wash
  composites differently over the row plane than over the card plane.
- **Some effect strengths are family-split even though every colour is not.**
  Brand amber stays family-invariant, but a *translucent wash over a plane* is
  not a fixed quantity: the same 0.35 alpha reads as a large change on a
  near-black plane and a much smaller one on a near-white one, because a light
  surface can only be tinted downward and never bloomed. The accent glow is
  therefore `GLOW_ALPHA` on the dark families and `GLOW_ALPHA_LIGHT` on the
  light ones, the same shape as the already family-split `SHADOW_MENU_DARK` /
  `_LIGHT`. This is a split in an *effect*, not a new colour rule: the hue is
  still the one brand token in both families.

## Amendment — 2026-10-15 (the token store moves to its own crate)

The decision above stands; the store's address moves. The widgetry split
(ADR 0018) lifted the token store, the font wiring and the icon set out of the
frontend into `riff-gui-theme`, so the first consequence now reads with a new
path: the token store is `crates/riff-gui-theme/src/theme.rs`, and it is still
both the store and the read source — every color, radius, type size, spacing
step and component dimension ships there, and view code reads it from there.
The enforcing sweeps moved with the rule they enforce: each widgetry crate
(`riff-gui-theme`, `riff-gui-components`, `riff-gui`) now carries the three
sweeps in its own `tests/token_sweeps.rs`, scanning its own source, and
`theme.rs` remains the one exempt file inside its own crate. Nothing here
changes what a token is or how the palettes derive; only where the store and
its guards live.

## Amendment — 2026-11-20 (the coexistence window)

The decision above stands, and the store's address does not move. During the
nsh rewrite's coexistence window (N1 through N14, ADR 0022) the egui three —
the egui-era `riff-gui-theme`, `riff-gui-components` and `riff-gui` — keep
`crates/riff-gui-theme/src/theme.rs` as both the store and the read source, and
their three per-crate `tests/token_sweeps.rs` keep enforcing it. What narrows is
the 2026-10-15 amendment's universal read-source claim: a second frontend now
draws beside them, and it does not read that store.

- **`riff-gui` reads nsh `Tokens` through `theme()`.** From N2 it reads its
  own `Signal<Palette>`; that store does not exist yet, and N2 appends the
  amendment that names it.
- **`theme.json` restyles `nsh_base` controls only.** It is never the riff
  palette's store.
- **nsh-shaped sweeps arrive at N2.** The egui sweeps' markers cannot fire on an
  nsh line, so pointing them at the new crate would pass vacuously; the rules
  are written when the values they judge exist.


## Amendment — 2026-11-21 (the nsh frontend names its store)

The decision above stands; the coexistence amendment's promised naming lands.
From N2 the nsh frontend's one authoritative theme store is the
`Signal<Palette>` the app owns (created in `crates/riff-gui/src/app.rs` at
N2; N3 moved the handle into the bridge's `UiState`,
`crates/riff-gui/src/bridge/state.rs`, and nothing about the store
changed), holding the
palette ported verbatim from `crates/riff-gui-theme/src/theme.rs` into
`crates/riff-gui/src/theme/` (`palette.rs` the 18 color slots and the four
variants, `tokens.rs` the type scale, radii, spacing, motion, chrome
dimensions and shadows, `fonts.rs` the four Inter weights, `icons.rs` the 35
Lucide glyphs). Every riff surface in the nsh frontend reads its colors from
that signal — `move || palette.get().surface` and so on — which is what makes
runtime dark/light and High Contrast switching a signal write, with no nsh
theme API involved.

- **`theme.json` restyles `nsh_base` controls only.** Its `cssVars` maps
  carry riff's palette under shadcn's token names so menus, dialogs and
  toasts sit close to riff; it is never the riff palette's store.
- **The egui store is untouched.** `crates/riff-gui-theme/src/theme.rs`
  stays the egui three's store and read source; the nsh port is a copy under
  the freeze, and `tests/theme_tests.rs` pins the ported values against it.
- **The sweeps moved with the rule.** `crates/riff-gui/tests/token_sweeps.rs`
  sweeps the nsh crate's own source for color constructions, dimension
  declarations and numeric spacing gaps; the four `src/theme/` store files are
  the exempt ones, as `theme.rs` was.

## Amendment 2026-11-21 — the egui store is deleted

N15 deleted the egui-era `crates/riff-gui-theme` with the other two egui crates. The
`Signal<Palette>` in `riff-gui`'s `UiState` is now the only theme store and
the only read source; there is no second store to keep in step. The palette,
tokens, fonts and icons live in `crates/riff-gui/src/theme/`, and the token
sweeps in `crates/riff-gui/tests/token_sweeps.rs` remain the enforcement.
`theme.json` still only restyles `nsh_base` defaults. The dual-theme decision
itself is unchanged: dark and light are one design behind a store, and High
Contrast is a variant over each.

## Amendment 2026-12-06 (brand fill and brand ink)

The decision above stands, and the color slot count grows by one. `brand_primary`
keeps `#f0821e` in both families because it paints fills that carry `on_brand`
text: the primary action button, the play circle's gradient, the save buttons and
the switch's on track. Text, icons and thin marks could not read that value on
light surfaces, where it measures 1.89:1 to 2.37:1, under both the 4.5:1 text
floor and the 3:1 mark floor. The palette therefore gains `brand_ink`: `#f0821e`
on the dark families and `#9a3412` on the light ones, measured at 5.21:1 or
better on every fill it paints on. High Contrast inherits its base, as it does
for the rest of the brand.

- **The rule becomes "brand fill is family-invariant; brand ink deepens in
  light".** The earlier amendments' "brand amber unchanged" still describes the
  fill; it no longer describes every brand read.
- **Contrast is checked for both tones.** `crates/riff-gui/tests/theme_tests.rs`
  holds `brand_ink` at 4.5:1 and 3:1 on background, surface, surface_2,
  surface_3, row_hover (composited over the row plane) and surface_row in all
  four variants, and keeps the fill's family invariance pinned.
- **The palette has 19 color slots.** `palette.rs` and the debug token fixture
  list the new slot; the N2 amendment's "18 color slots" records the palette as
  it stood then, not a current count.
- **The favorited heart is not a brand mark.** It takes `ink` when set and
  `ink_3` at rest, so a favorites-heavy listing does not turn the one lamp into
  a field.

## Amendment 2027-01-01 (High Contrast re-picks planes, ink and boundaries)

The decision above stands, and High Contrast remains a variant over each base
rather than a third design: `brand_primary`, `brand_ink`, `on_brand` and the
four status colors still inherit. What changes is how much of the token set the
variant re-picks. The earlier shape made the variant invisible: `high_contrast()`
touched six slots, none of them a plane or `ink_3`, so the window, cards, rows
and most text painted the same pixels in the base and the High Contrast
variant, and the `nsh_base` controls had no High Contrast token set at all.

- **High Contrast pins the planes to the family's extremes.** The dark variant
  puts its window on pure `#000000` and the light variant on pure `#ffffff`,
  with the five surfaces above each extreme keeping the family's warm / cool
  cast (`#0f0e0d` … `#2e2a26` dark, `#f7f8fa` … `#d8dde2` light). This is the
  one sanctioned exception to the Warm Black Rule: the rule governs the base
  families, not the accessibility override. The 2026-09-27 amendment's
  "inherited unchanged by High Contrast, which re-picks no surface" is
  superseded.
- **The whole ink ladder is pinned.** Dark `#ffffff` / `#e0e0e6` / `#c2c2cc`,
  light `#000000` / `#1a1a1a` / `#333333`: `ink`, `ink_2` and `ink_3` all
  measure at or above the 7:1 AAA text floor on every fill. The tertiary rung
  used to be AA-only; metadata, counts and hints are text and get the same
  treatment.
- **Boundaries clear the 3:1 non-text floor** (WCAG 1.4.11) on every plane:
  hairlines at 46% and borders at 60% of white (dark) or black (light). The base
  hairline reads under 1.6:1 on its window, which is why the old "roughly
  doubled" alphas were still invisible. The hover wash strengthens to brand
  amber at 23% (dark) / 36% (light), capped by the brand-ink floor a hovered
  row's text must still clear; hover and selection under High Contrast are
  meant to be carried mainly by boundaries, not by fill alone.
- **Thirteen of twenty slots move; the seven brand/status slots inherit.**
  `crates/riff-gui-theme/tests/theme_tests.rs` pins the split, the 7:1 ink
  floor on all six fills, and the 3:1 boundary floor over every plane.
- **`nsh_base` follows the variant too.** `theme-high-contrast.json` mirrors
  `theme.json` under the same token names, its `light` map holding the High
  Contrast Light values and its `dark` map the High Contrast Dark ones.
  `theme_tokens_for_variant` picks it for the two High Contrast variants, and
  the app calls it through `i18n::apply_appearance` from the appearance effect
  (and through `apply_language` on startup / language switches), so menus,
  dialogs and toasts repaint with the variant. `theme.json` stays the base
  theme; neither file is the palette store.
