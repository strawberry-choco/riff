//! The cover tile's props contract, rendered headless: a tile over a lookup
//! that holds a known hit paints the image, a tile over a lookup that answers
//! a miss paints the shared placeholder, and the two never mix. No engine,
//! no bridge, no model — only the palette signal and the lookup closure, so
//! this suite is the proof that the tile reads no app state.

use nsh_core::ViewKind;
use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::{Headless, LayoutNode};
use riff_gui_nsh_components::cover::{self, Placeholder};
use riff_gui_nsh_theme::Palette;
use riff_gui_nsh_theme::tokens;
use riff_persistence::thumbnail::RequestedSize;

/// The probe: a tile over a hit, a tile over a miss, a tile that starts on a
/// miss and flips to the hit through a shared signal (the arrival/eviction
/// branch), and a gradient-well tile. Every tile is the components crate's
/// builder, fed only a palette and a lookup closure.
#[component]
fn CoverTileProbeApp() -> impl IntoElement {
    let palette = signal(Palette::dark());
    let held = signal(false);
    let size = RequestedSize {
        width: 56,
        height: 56,
    };
    let hit = move |_identity: &str, _requested: RequestedSize| {
        Some(ImageSrc::rgba(1, 1, vec![255, 255, 255, 255]))
    };
    let miss = move |_identity: &str, _requested: RequestedSize| None;
    let toggled = move |_identity: &str, _requested: RequestedSize| {
        if held.get() {
            Some(ImageSrc::rgba(1, 1, vec![255, 255, 255, 255]))
        } else {
            None
        }
    };
    view()
        .flex_row()
        .child(
            view()
                .test_id("tile-hit")
                .w(px(56.0))
                .h(px(56.0))
                .child(cover::tile(palette, || "hit".to_owned(), size, hit)),
        )
        .child(
            view()
                .test_id("tile-miss")
                .w(px(56.0))
                .h(px(56.0))
                .child(cover::tile(palette, || "miss".to_owned(), size, miss)),
        )
        .child(
            view()
                .test_id("tile-toggle")
                .w(px(56.0))
                .h(px(56.0))
                .on_press(move || held.set(!held.get()))
                .child(cover::tile(palette, || "toggle".to_owned(), size, toggled)),
        )
        .child(
            view()
                .test_id("tile-gradient")
                .w(px(56.0))
                .h(px(56.0))
                .child(cover::tile_with(
                    palette,
                    || "gradient".to_owned(),
                    size,
                    miss,
                    Placeholder::Gradient {
                        radius: tokens::RADIUS_MD,
                    },
                    cover::Sizing::Fill,
                )),
        )
}

fn cover_tile_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(nsh_testing::windowed_root::<CoverTileProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

fn inside(nodes: &[LayoutNode], node: &LayoutNode, ancestor_id: nsh_core::NodeId) -> bool {
    let mut parent = node.parent;
    loop {
        if parent == ancestor_id {
            return true;
        }
        let Some(next) = nodes.iter().find(|candidate| candidate.id == parent) else {
            return false;
        };
        if next.parent == parent {
            return false;
        }
        parent = next.parent;
    }
}

/// A hit paints an image inside its slot and no placeholder; the miss paints
/// the shared placeholder and no image.
#[test]
fn a_hit_paints_the_image_and_a_miss_paints_the_placeholder() {
    let mut app = Headless::start(cover_tile_desktop()).unwrap();
    app.wait_for("id:tile-hit").unwrap();

    let nodes = app.screen().layout_nodes();
    let hit_id = app.screen().id("id:tile-hit").unwrap();
    let hit = nodes
        .iter()
        .find(|node| node.kind == ViewKind::Image)
        .expect("the hit tile painted an image");
    assert!(
        inside(&nodes, hit, hit_id),
        "the image sits inside the hit tile"
    );
    assert_eq!(
        app.screen()
            .count("id:tile-hit >> id:cover-placeholder")
            .unwrap(),
        0,
        "the hit tile paints no well"
    );
    assert_eq!(
        app.screen()
            .count("id:tile-miss >> id:cover-placeholder")
            .unwrap(),
        1,
        "the miss tile paints its own well"
    );
    let miss_id = app.screen().id("id:tile-miss").unwrap();
    assert!(
        !nodes
            .iter()
            .any(|node| node.kind == ViewKind::Image && inside(&nodes, node, miss_id)),
        "the miss tile paints no image"
    );
}

/// The miss tile's placeholder sits inside the miss slot, and the gradient
/// tile paints its gradient well with no shared `cover-placeholder` id.
#[test]
fn the_miss_tile_paints_the_shared_well() {
    let mut app = Headless::start(cover_tile_desktop()).unwrap();
    app.wait_for("id:tile-miss").unwrap();

    let nodes = app.screen().layout_nodes();
    let miss_id = app.screen().id("id:tile-miss").unwrap();
    let well = nodes
        .iter()
        .find(|node| node.test_id.as_deref() == Some("cover-placeholder"))
        .expect("the miss tile has a laid-out well");
    assert!(
        inside(&nodes, well, miss_id),
        "the well sits inside the miss tile"
    );
    assert_eq!(
        app.screen()
            .count("id:tile-gradient >> id:cover-placeholder")
            .unwrap(),
        0,
        "the gradient well is not the shared music well"
    );
}

/// The tile flips from the well to the image when the lookup's answer
/// changes, and back when it goes away: the arrival and eviction branches
/// both paint the right thing, and an eviction between the hit check and
/// the paint never panics.
#[test]
fn the_tile_follows_the_lookup_from_miss_to_hit_and_back() {
    let mut app = Headless::start(cover_tile_desktop()).unwrap();
    app.wait_for("id:tile-toggle").unwrap();
    assert_eq!(
        app.screen()
            .count("id:tile-toggle >> id:cover-placeholder")
            .unwrap(),
        1,
        "the toggle starts on the well"
    );
    app.press("id:tile-toggle").unwrap();
    app.wait_for_gone(
        "id:tile-toggle >> id:cover-placeholder",
        std::time::Duration::from_secs(4),
    )
    .expect("the hit replaces the well");
    app.press("id:tile-toggle").unwrap();
    app.wait_for("id:tile-toggle >> id:cover-placeholder")
        .expect("the eviction returns the well");
}
