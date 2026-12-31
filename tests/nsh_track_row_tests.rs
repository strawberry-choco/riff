//! The track row's props contract, rendered headless: one row per [`RowMode`]
//! drawn through the components crate's builder alone — no engine, no bridge,
//! no model — asserting the composed accessible label and the painted
//! markers (missing, offline, playing). This suite is the proof that the row
//! reads no app state.

use std::sync::Arc;
use std::time::Duration;

use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use riff_gui_components::track_row::{self, RowActions, RowMode, RowProps, TrackRowView};
use riff_gui_theme::Palette;
use riff_persistence::thumbnail::RequestedSize;
use riff_persistence::track::TrackId;

fn row_facts(_mode: RowMode, offline: bool, missing: bool, favorite: bool) -> TrackRowView {
    TrackRowView {
        index: 4,
        id: TrackId("/music/row.wav".to_owned()),
        title: "A Track".to_owned(),
        artist: "An Artist".to_owned(),
        album: "An Album".to_owned(),
        track_number: Some(3),
        duration: Some(Duration::from_secs(201)),
        favorite,
        file_path: "/music/row.wav".to_owned(),
        format: "WAV".to_owned(),
        missing,
        offline,
        flags: 0,
        finding_kind: None,
    }
}

fn playing_probe() -> impl IntoElement {
    let palette = signal(Palette::dark());
    let selection = signal(None);
    let facts = move || row_facts(RowMode::Library, false, false, false);
    let lookup = |_identity: &str, _requested: RequestedSize| -> Option<ImageSrc> { None };
    view().w(px(600.0)).child(track_row::row_of(
        RowProps {
            palette,
            selection,
            mode: RowMode::Library,
            playlist: None,
            cover_requested: RequestedSize {
                width: 56,
                height: 56,
            },
        },
        facts,
        |_id: &TrackId| true,
        |_index: usize| false,
        lookup,
        actions(),
    ))
}

fn actions() -> RowActions {
    RowActions {
        on_select: Arc::new(|_id| {}),
        on_play: Arc::new(|_id| {}),
        on_favorite: Arc::new(|_id, _| {}),
        on_menu: Arc::new(|_row, _playlist, _at| {}),
    }
}

fn row_probe(mode: RowMode, offline: bool, missing: bool, favorite: bool) -> impl IntoElement {
    let palette = signal(Palette::dark());
    let selection = signal(None);
    let facts = move || row_facts(mode, offline, missing, favorite);
    let lookup = |_identity: &str, _requested: RequestedSize| -> Option<ImageSrc> { None };
    view().w(px(600.0)).child(track_row::row_of(
        RowProps {
            palette,
            selection,
            mode,
            playlist: None,
            cover_requested: RequestedSize {
                width: 56,
                height: 56,
            },
        },
        facts,
        |_id: &TrackId| false,
        |_index: usize| false,
        lookup,
        actions(),
    ))
}

#[component]
fn TrackRowProbeApp() -> impl IntoElement {
    view()
        .flex_col()
        .child(view().test_id("library-row").child(row_probe(
            RowMode::Library,
            false,
            false,
            false,
        )))
        .child(
            view()
                .test_id("album-row")
                .child(row_probe(RowMode::Album, false, false, false)),
        )
        .child(view().test_id("playlist-row").child(row_probe(
            RowMode::Playlist,
            false,
            false,
            false,
        )))
        .child(view().test_id("duplicate-row").child(row_probe(
            RowMode::Duplicate,
            false,
            false,
            false,
        )))
        .child(
            view()
                .test_id("missing-row")
                .child(row_probe(RowMode::Library, false, true, false)),
        )
        .child(
            view()
                .test_id("offline-row")
                .child(row_probe(RowMode::Library, true, false, false)),
        )
        .child(view().test_id("playing-row").child(playing_probe()))
}

fn track_row_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(
        nsh_testing::windowed_root::<TrackRowProbeApp>()
            .translations(riff_gui_model::i18n::translations()),
    );
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

#[test]
fn each_row_mode_renders_its_composed_label_and_markers() {
    let mut app = Headless::start(track_row_desktop()).unwrap();
    app.wait_for("id:library-row").unwrap();

    // The composed label is the row's accessible name; the marker ids are
    // the painted markers the label names.
    for (row, expected) in [
        ("library-row", "A Track, An Artist, An Album, 3:21"),
        ("album-row", "A Track, An Artist, An Album, 3:21"),
        ("playlist-row", "A Track, An Artist, An Album, 3:21"),
        ("duplicate-row", "A Track, /music/row.wav, WAV, 3:21"),
    ] {
        let matched = app
            .screen()
            .matches(&format!("id:{row} >> label:{expected}"))
            .unwrap();
        assert!(
            matched,
            "{row}: the composed label is {expected:?}, got {:?}",
            app.screen().texts()
        );
    }

    assert_eq!(
        app.screen()
            .count("id:missing-row >> id:row-missing")
            .unwrap(),
        1,
        "the missing row paints its marker"
    );
    assert_eq!(
        app.screen()
            .count("id:offline-row >> id:track-offline")
            .unwrap(),
        1,
        "the offline row paints its marker"
    );
    assert_eq!(
        app.screen()
            .count("id:library-row >> id:row-missing")
            .unwrap(),
        0,
        "a present row paints no missing marker"
    );
    assert_eq!(
        app.screen()
            .count("id:playing-row >> id:row-playing")
            .unwrap(),
        1,
        "the playing row paints its now-playing marker"
    );
    assert_eq!(
        app.screen()
            .count("id:library-row >> id:row-playing")
            .unwrap(),
        0,
        "a row that is not playing paints no now-playing marker"
    );

    // Each mode picks its own column set, which the composed label cannot
    // show: the album and playlist rows carry a number cell where the art
    // would stand, and the album row hides the cover while the library row
    // keeps both artist and album.
    for (row, number, cover, artist, album) in [
        ("library-row", 0, 1, 1, 1),
        ("album-row", 1, 0, 0, 0),
        ("playlist-row", 1, 1, 1, 0),
        ("duplicate-row", 0, 0, 0, 0),
    ] {
        for (cell, expected) in [
            ("row-number", number),
            ("row-cover", cover),
            ("row-artist", artist),
            ("row-album", album),
        ] {
            assert_eq!(
                app.screen()
                    .count(&format!("id:{row} >> id:{cell}"))
                    .unwrap(),
                expected,
                "{row}: {cell} cells"
            );
        }
    }
    assert!(
        app.screen()
            .matches("id:playing-row >> label:/playing$/")
            .unwrap(),
        "the playing row's composed label ends with its playing fragment"
    );
}
