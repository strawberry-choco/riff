//! The sort header's props contract, rendered headless: the listing header
//! takes its palette, its current order, its mode and its intents as
//! arguments — no engine, no bridge, no model — and paints the same indicator
//! and the same ten-row menu. This suite is the proof that the header reads no
//! app state.

use std::sync::Arc;

use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use riff_gui_nsh_components::sort_header::{
    self, EntitySortProps, SortHeaderActions, SortHeaderProps,
};
use riff_gui_nsh_components::track_row::RowMode;
use riff_gui_nsh_theme::Palette;
use riff_persistence::track::TrackSort;

/// The ten menu labels, in the header's own order.
const MENU_LABELS: [&str; 10] = [
    "Track No. \u{2191}",
    "Track No. \u{2193}",
    "Title A\u{2013}Z",
    "Title Z\u{2013}A",
    "Artist A\u{2013}Z",
    "Artist Z\u{2013}A",
    "Album A\u{2013}Z",
    "Album Z\u{2013}A",
    "Time \u{2191}",
    "Time \u{2193}",
];

#[component]
fn SortHeaderProbeApp() -> impl IntoElement {
    let palette = signal(Palette::dark());
    let asc = signal(TrackSort::ArtistAsc);
    let desc = signal(TrackSort::ArtistDesc);
    let chosen = signal(String::new());
    let entity = signal((false, false));

    let asc_actions = SortHeaderActions {
        on_sort: Arc::new(move |next: TrackSort| chosen.set(format!("{next:?}"))),
    };
    let desc_actions = SortHeaderActions {
        on_sort: Arc::new(|_next| {}),
    };
    let entity_toggle = Arc::new(move || {
        let (roots, drills) = entity.get();
        entity.set((!roots, drills));
    });

    view()
        .flex_col()
        .child(
            view()
                .test_id("file-header")
                .child(sort_header::track_header(
                    SortHeaderProps {
                        palette,
                        sort: signal(TrackSort::NumberAsc),
                        mode: RowMode::Library,
                    },
                    SortHeaderActions {
                        on_sort: Arc::new(|_next| {}),
                    },
                )),
        )
        .child(
            view()
                .test_id("asc-header")
                .child(sort_header::track_header(
                    SortHeaderProps {
                        palette,
                        sort: asc,
                        mode: RowMode::Library,
                    },
                    asc_actions,
                )),
        )
        .child(
            view()
                .test_id("desc-header")
                .child(sort_header::track_header(
                    SortHeaderProps {
                        palette,
                        sort: desc,
                        mode: RowMode::Library,
                    },
                    desc_actions,
                )),
        )
        .child(
            view()
                .test_id("entity-header")
                .child(sort_header::entity_sort_bar(
                    EntitySortProps {
                        palette,
                        desc: entity,
                        root: true,
                    },
                    || 3,
                    entity_toggle,
                )),
        )
        .child(view().test_id("chosen").child(text(move || chosen.get())))
}

fn sort_header_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(
        nsh_testing::windowed_root::<SortHeaderProbeApp>()
            .translations(riff_gui_nsh::translations()),
    );
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

#[test]
fn the_header_marks_the_field_holding_the_listing_and_its_reverse() {
    let mut app = Headless::start(sort_header_desktop()).unwrap();
    app.wait_for("id:asc-header >> text:Artist \u{2191}")
        .unwrap();

    // The field holding the listing carries the arrow; the others are plain.
    for (field, expected) in [
        ("title", "Title"),
        ("artist", "Artist \u{2191}"),
        ("album", "Album"),
        ("time", "Time"),
    ] {
        let matched = app
            .screen()
            .matches(&format!(
                "id:asc-header >> id:header-{field} >> text:{expected}"
            ))
            .unwrap();
        assert!(
            matched,
            "ascending: header-{field} is {expected:?}, got {:?}",
            app.screen().texts()
        );
    }

    // The reverse order carries the down arrow on the same field.
    let matched = app
        .screen()
        .matches("id:desc-header >> id:header-artist >> text:Artist \u{2193}")
        .unwrap();
    assert!(
        matched,
        "descending: header-artist is \"Artist ↓\", got {:?}",
        app.screen().texts()
    );
    assert_eq!(
        app.screen()
            .count("id:desc-header >> text:Artist \u{2191}")
            .unwrap(),
        0,
        "the descending header paints no up arrow"
    );

    // A press on a field asks the host for that field's order, or its
    // reverse when the field already holds the listing.
    app.press("id:asc-header >> id:header-artist").unwrap();
    app.wait_for("id:chosen >> text:ArtistDesc").unwrap();
    app.press("id:asc-header >> id:header-title").unwrap();
    app.wait_for("id:chosen >> text:TitleAsc").unwrap();
}

#[test]
fn the_menu_lists_every_order_and_reports_the_choice() {
    let mut app = Headless::start(sort_header_desktop()).unwrap();
    app.wait_for("id:asc-header >> id:track-sort").unwrap();

    app.press("id:asc-header >> id:track-sort").unwrap();
    let menu = app.menu().expect("the sort menu opens");
    let labels: Vec<&str> = menu.iter().map(|entry| entry.label.as_str()).collect();
    assert_eq!(
        labels, MENU_LABELS,
        "the menu lists the ten orders in the same order"
    );
    let checked: Vec<&str> = menu
        .iter()
        .filter(|entry| entry.checked == Some(true))
        .map(|entry| entry.label.as_str())
        .collect();
    assert_eq!(
        checked,
        ["Artist A\u{2013}Z"],
        "only the standing order is checked"
    );

    app.choose_menu_item("Title Z\u{2013}A").unwrap();
    app.wait_for("id:chosen >> text:TitleDesc").unwrap();
}

#[test]
fn the_entity_bar_takes_its_direction_and_its_toggle_as_props() {
    let mut app = Headless::start(sort_header_desktop()).unwrap();
    app.wait_for("id:entity-sort >> text:A\u{2013}Z").unwrap();

    app.press("id:entity-sort").unwrap();
    app.wait_for("id:entity-sort >> text:Z\u{2013}A").unwrap();
}

#[test]
fn the_file_order_standing_shows_its_own_label() {
    let mut app = Headless::start(sort_header_desktop()).unwrap();

    // The leading cell shows `# ↑` while the standing order is the canonical
    // one; the entity columns carry no arrow because none of them holds the
    // listing.
    app.wait_for("id:file-header >> id:track-sort-label")
        .unwrap();
    let texts = app.screen().texts();
    assert!(
        texts.iter().any(|t| *t == "# \u{2191}"),
        "file order: the leading cell reads \"# \u{2191}\", got {texts:?}"
    );
    assert_eq!(
        app.screen()
            .count("id:file-header >> id:header-title >> text:Title \u{2191}")
            .unwrap(),
        0,
        "file order: the title column paints no arrow"
    );
}
