//! The ring treatment's fixture: the focus ring the theme crate exports,
//! rendered by a widget that names no shell type. The theme crate is the
//! ring's home (the widget crate may depend on it and nothing else in the
//! frontend), so these probes import `riff_gui_nsh_theme::ring` alone and
//! read the rendered style through the headless screen.
//!
//! The reserved-box geometry is the invariant the fixture guards: the
//! hairline width is the same at rest and on focus, the box the ring paints
//! never moves, and the Tab ring stays distinguishable from the cursor ring
//! (the cursor ring paints while its signal says focused, the Tab ring only
//! under the core's `focus-visible` state, so a pointer press does not paint
//! it).

use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use riff_gui_nsh::components::button::{self, Density, Weight};
use riff_gui_nsh_theme::Palette;
use riff_gui_nsh_theme::ring::{ring_when, tab_ring};
use riff_gui_nsh_theme::tokens;

use crate::bounds_of;

/// The ring probe: a cursor-ringed view driven by a shared signal, a
/// Tab-ringed view, and the app's own button — no shell import in sight.
#[component]
fn RingProbeApp() -> impl IntoElement {
    let palette = signal(Palette::dark());
    let cursor = signal(false);
    view()
        .flex_col()
        .child(
            view()
                .test_id("ring-toggle")
                .w(px(40.0))
                .h(px(20.0))
                .on_press(move || cursor.set(!cursor.get()))
                .into_element(),
        )
        .child(
            ring_when(
                view()
                    .test_id("ring-cursor")
                    .w(px(80.0))
                    .h(px(24.0))
                    .focusable(true),
                move || cursor.get(),
                palette,
            )
            .into_element(),
        )
        .child(
            tab_ring(
                view()
                    .test_id("ring-tab")
                    .w(px(80.0))
                    .h(px(24.0))
                    .focusable(true)
                    .on_press(move || {}),
                palette,
            )
            .into_element(),
        )
        .child(
            button::text(
                palette,
                "ring-button",
                "Ring button",
                "Ring button",
                Weight::Secondary,
                Density::Standard,
                move || {},
            )
            .into_element(),
        )
}

fn ring_probe() -> Headless {
    let mut config = EngineConfig::new(crate::windowed_root::<RingProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(320.0), px(200.0));
    let mut app = Headless::start(config).expect("the ring probe starts");
    app.wait_for("id:ring-cursor")
        .expect("the cursor view lays out");
    app
}

/// The border width the view shows on its top edge.
fn border_width(app: &Headless, selector: &str) -> f32 {
    app.screen()
        .view_style(selector)
        .expect("the style reads")
        .expect("the view is mounted")
        .border_widths[0]
        .0
}

/// The border colour the view shows on its top edge, packed `0xRRGGBBAA`.
fn border_color(app: &Headless, selector: &str) -> u32 {
    app.screen()
        .view_style(selector)
        .expect("the style reads")
        .expect("the view is mounted")
        .border_colors[0]
}

/// The corner radii the view shows.
fn corner_radii(app: &Headless, selector: &str) -> [f32; 4] {
    app.screen()
        .view_style(selector)
        .expect("the style reads")
        .expect("the view is mounted")
        .corner_radii
        .map(|radius| radius.0)
}

/// The cursor ring paints the palette token only while its signal holds,
/// on a hairline whose width is reserved at rest, and focus moves nothing.
#[test]
fn the_theme_cursor_ring_reserves_its_box_and_paints_only_when_focused() {
    let expected = crate::ring_color(Palette::dark());
    let mut app = ring_probe();
    let rest_bounds = bounds_of(&app, app.screen().id("id:ring-cursor").unwrap());

    assert_eq!(
        border_width(&app, "id:ring-cursor"),
        tokens::BORDER_HAIRLINE,
        "the ring's hairline is reserved at rest"
    );
    assert_eq!(
        border_color(&app, "id:ring-cursor"),
        0,
        "the cursor ring rests invisible"
    );
    assert_eq!(
        corner_radii(&app, "id:ring-cursor"),
        [tokens::RADIUS_SM; 4],
        "the ring is the theme's small radius"
    );

    // The probe's own toggle drives the ring's signal: the border is the
    // hairline width at every moment, so only its colour moves.
    app.press("id:ring-toggle").unwrap();
    let focused = app.screen().id("id:ring-cursor").unwrap();
    assert_eq!(
        border_width(&app, "id:ring-cursor"),
        tokens::BORDER_HAIRLINE,
        "the hairline width does not change on focus"
    );
    assert_eq!(
        border_color(&app, "id:ring-cursor"),
        expected,
        "the focused cursor view paints the palette's focus ring"
    );
    assert_eq!(
        bounds_of(&app, focused),
        rest_bounds,
        "the reserved ring keeps the view's geometry on focus"
    );

    // Toggled back off, the reserved hairline is invisible again.
    app.press("id:ring-toggle").unwrap();
    assert_eq!(
        border_width(&app, "id:ring-cursor"),
        tokens::BORDER_HAIRLINE,
        "the hairline is still reserved at rest"
    );
    assert_eq!(
        border_color(&app, "id:ring-cursor"),
        0,
        "the unfocused cursor view paints nothing"
    );
}

/// The Tab ring is the keyboard's: the hairline is reserved at rest, a
/// pointer press gives focus without painting it, and Tab paints the same
/// palette token with the same box.
#[test]
fn the_theme_tab_ring_paints_only_under_keyboard_focus_visible() {
    let expected = crate::ring_color(Palette::dark());
    let mut app = ring_probe();
    let rest_bounds = bounds_of(&app, app.screen().id("id:ring-tab").unwrap());

    assert_eq!(
        border_width(&app, "id:ring-tab"),
        tokens::BORDER_HAIRLINE,
        "the Tab ring reserves the hairline at rest"
    );
    assert_eq!(
        border_color(&app, "id:ring-tab"),
        0,
        "the Tab ring rests invisible"
    );

    // A pointer press focuses the view with the pointer modality: the
    // cursor ring's `focus:` state would paint, but focus-visible does not.
    app.press("id:ring-tab").unwrap();
    let pressed = app.screen().id("id:ring-tab").unwrap();
    assert_ne!(
        border_color(&app, "id:ring-tab"),
        expected,
        "a pointer press never paints the Tab ring"
    );
    assert_eq!(
        bounds_of(&app, pressed),
        rest_bounds,
        "the pointer press moves nothing"
    );

    // Tab moves the keyboard focus onto it; the core's focus-visible state
    // paints the token.
    let mut seen = false;
    for _ in 0..4 {
        app.press_key("tab").unwrap();
        let focused = app.screen().id("id:ring-tab").unwrap();
        if border_color(&app, "id:ring-tab") == expected {
            seen = true;
            assert_eq!(
                border_width(&app, "id:ring-tab"),
                tokens::BORDER_HAIRLINE,
                "the Tab ring is the shared hairline"
            );
            assert_eq!(
                bounds_of(&app, focused),
                rest_bounds,
                "the reserved Tab ring keeps the view's geometry"
            );
            break;
        }
    }
    assert!(seen, "Tab reaches the view and paints the focus ring");
}

/// The button paints the same hairline and the same reserved box at rest and
/// on focus: a change to the hairline width or to the box between states
/// fails here.
#[test]
fn the_button_reserves_the_same_hairline_box_at_rest_and_on_focus() {
    let expected = crate::ring_color(Palette::dark());
    let mut app = ring_probe();
    let rest_bounds = bounds_of(&app, app.screen().id("id:ring-button").unwrap());

    assert_eq!(
        border_width(&app, "id:ring-button"),
        tokens::BORDER_HAIRLINE,
        "the button reserves the shared hairline at rest"
    );
    assert_ne!(
        border_color(&app, "id:ring-button"),
        expected,
        "the button rests without the focus ring"
    );

    let mut focused = false;
    for _ in 0..6 {
        app.press_key("tab").unwrap();
        let current = app.screen().id("id:ring-button").unwrap();
        if border_color(&app, "id:ring-button") == expected {
            focused = true;
            assert_eq!(
                border_width(&app, "id:ring-button"),
                tokens::BORDER_HAIRLINE,
                "the button's focus ring is the same hairline"
            );
            assert_eq!(
                bounds_of(&app, current),
                rest_bounds,
                "the button's reserved box does not move on focus"
            );
            break;
        }
    }
    assert!(focused, "Tab reaches the button and paints its ring");
}
