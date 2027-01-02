//! N4's app shell, driven headless over the mock runtime: the real
//! `shell::install` mounted over the same mock ports the bridge tests
//! compose, so the suite asserts the production tree, not a stand-in.
//!
//! Three proofs, one per behavior the shell owns that a headless engine can
//! see. Space toggles playback through the shell's key map and the real
//! transport. The window-frame loop runs whole: a fresh store's shell
//! reports the headless window's frame and the pump's frame-end diff-commit
//! lands it (read back through the port), and a store that carries a saved
//! frame restores it onto the headless window at mount. A press is what
//! drives `catch_up`, so the persist proof presses the reader twice: the
//! first press settles the commit, the second reads the settled row.
//!
//! What is not assertable headless is recorded in the N4 evidence: the
//! search field's real input focus (mod+k) has no headless text surface.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::{MockRuntime, mock_runtime};
use crossbeam_channel::unbounded;
use nsh_base::button;
use nsh_core::prelude::*;
use nsh_core::{Checked, Command, MountItem, NodeId, ViewKind};
use nsh_engine::EngineConfig;
use nsh_testing::{DragOptions, Headless, Screen};
use riff_backend::app::errors::StoreError;
use riff_backend::app::events::BackendEvents;
use riff_backend::app::preferences::{Preferences, WindowGeometry};
use riff_backend::app::state::PlaybackSession;
use riff_backend::app::store::{
    CustomSmartPlaylist, FidelityCoverage, FidelityStamp, FidelityStore, FlaggedTrack,
    StoreGeneration, TrackFidelity,
};
use riff_backend::app::transport::ChannelTransport;
use riff_backend::app::views::SessionViews;
use riff_backend::domain::{
    Continuation, PlaybackCommand, PlaybackPosition, PlaybackQueue, PlaybackState, Playlist,
    PlaylistId, SmartPlaylistKind, Track, TrackId, Trigger,
};
use riff_gui_bridge::{UiModel, install};
use riff_gui_model::UpdateCheckState;
use riff_gui_theme::type_roles::TypeRole;

use riff_backend::app::MutexExt;

use crate::mocks::{
    FakeTagEdits, MockLibraryQueryStore, MockPlaylistStore, MockScans, MockSettingsStore,
    RecordingFidelity, SettingsCall,
};
use crate::nsh_bridge_tests::spawn_command_applier;
use crate::nsh_flow_tests::FlowPlaylists;
use crate::{
    BorderMap, border_observer, bounds_of, id_text, open_properties, ring_color, text_of,
    top_border, top_border_width,
};

/// The frame the restore probe's store carries, small enough to fit the
/// headless display's visible bounds untouched.
const RESTORED_FRAME: WindowGeometry = WindowGeometry {
    x: Some(64.0),
    y: Some(32.0),
    width: Some(800.0),
    height: Some(600.0),
    maximized: false,
};

fn desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<ShellProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config
}

fn desktop_restore() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<ShellRestoreProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    // The shell restores the frame on the first pump tick after mount; the
    // system clock can deliver the read before that tick, so run the probe
    // on the manual clock and settle the frame before asserting.
    config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::now());
    config
}

/// The desktop probe over a store that carries the Full Background load
/// profile, so a "restart" hydrates Full.
fn desktop_with_load_profile() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<ShellLoadProfileProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config
}

/// The desktop-sized window the keyboard toast acceptance runs in, so the
/// Settings page's content is on screen after Enter activates its chrome
/// slot.
fn toast_desktop() -> EngineConfig {
    let mut config = desktop();
    config.viewport = size(px(1280.0), px(800.0));
    config
}

/// The readout the store probe renders once a press reads the settings row
/// back through the port.
fn geometry_text(geometry: WindowGeometry) -> String {
    format!(
        "geom {:?} {:?} {:?} {:?} {}",
        geometry.x, geometry.y, geometry.width, geometry.height, geometry.maximized
    )
}

/// The persisted tool-layout values a probe's store seeds before hydration.
struct ToolLayoutSeed {
    order: &'static str,
    active: &'static str,
    open: bool,
    properties: bool,
    right_active: &'static str,
}

/// A rail tab's laid-out top edge, used to assert the visual tab order.
fn rail_tab_y(app: &Headless, test_id: &str) -> f32 {
    app.screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some(test_id))
        .unwrap_or_else(|| panic!("{test_id} lays out"))
        .bounds
        .origin
        .y
        .0
}

/// The probe's one body: the mock runtime (the bridge tests' composition)
/// under the real shell, plus a press that counts the settings commits the
/// pump's diff-commit made and renders the persisted row. The handle is
/// hydrated first so the sessions and the snapshot agree — the one diff a
/// resting probe can produce is the shell's own window-frame report.
fn probe(preset: Option<WindowGeometry>, appearance: i64) -> impl IntoElement {
    probe_full(preset, appearance, None, 1, "")
}

fn probe_with(
    preset: Option<WindowGeometry>,
    appearance: i64,
    layout: Option<ToolLayoutSeed>,
) -> impl IntoElement {
    probe_full(preset, appearance, layout, 1, "")
}

fn probe_full(
    preset: Option<WindowGeometry>,
    appearance: i64,
    layout: Option<ToolLayoutSeed>,
    load_profile: i64,
    language: &'static str,
) -> impl IntoElement {
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), Vec::new());

    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

    let shared_row: Arc<Mutex<riff_backend::app::store::Settings>> =
        Arc::new(Mutex::new(Default::default()));
    let shared_row_read = Arc::clone(&shared_row);
    let shared_calls: Arc<Mutex<Vec<SettingsCall>>> = Arc::new(Mutex::new(Vec::new()));
    let shared_calls_read = Arc::clone(&shared_calls);
    let mut settings_store = MockSettingsStore {
        shared_calls: Some(shared_calls),
        shared_state: Some(shared_row),
        ..MockSettingsStore::default()
    };
    settings_store.state.scalars.appearance = appearance;
    settings_store.state.scalars.load_profile = load_profile;
    settings_store.state.scalars.language = language.to_owned();
    if let Some(layout) = layout {
        settings_store.state.scalars.left_tool_order = layout.order.to_owned();
        settings_store.state.scalars.left_tool_active = layout.active.to_owned();
        settings_store.state.scalars.left_tool_open = layout.open;
        settings_store.state.scalars.properties_open = layout.properties;
        settings_store.state.scalars.right_tool_active = layout.right_active.to_owned();
    }
    if let Some(geometry) = preset {
        settings_store.state.scalars.window_x = geometry.x;
        settings_store.state.scalars.window_y = geometry.y;
        settings_store.state.scalars.window_width = geometry.width;
        settings_store.state.scalars.window_height = geometry.height;
        settings_store.state.scalars.window_maximized = geometry.maximized;
    }
    let library = Arc::new(Mutex::new(
        riff_backend::app::state::LibrarySession::default(),
    ));
    let library_read = Arc::clone(&library);
    let profile_library_read = Arc::clone(&library);
    let preferences = Preferences::hydrate(
        &playback,
        &library,
        &settings_store,
        &ChannelTransport::new(unbounded().0),
    );

    // The sidebar's seed: every section kind carries a non-default answer —
    // the library totals, one built-in smart list's total, and one user
    // playlist's entry count — so a row that shows a default is visible.
    let playlist_store = MockPlaylistStore::with_playlists(vec![(
        PlaylistId("mix".to_owned()),
        "Mix".to_owned(),
        vec![
            TrackId("/music/probe/one.wav".to_owned()),
            TrackId("/music/probe/two.wav".to_owned()),
            TrackId("/music/probe/three.wav".to_owned()),
        ],
    )]);

    let views = SessionViews::new(
        Box::new(MockLibraryQueryStore {
            // The settled-library seam: a store the scan finished on long
            // ago, whose counts the sidebar must show without any
            // LibraryChanged event firing.
            library_counts: riff_persistence::store::LibraryCounts {
                tracks: 2,
                artists: 1,
                albums: 1,
                genres: 1,
            },
            smart_list_counts: vec![
                (SmartPlaylistKind::Favorites, 4),
                (SmartPlaylistKind::RecentlyAdded, 7),
            ],
            ..MockLibraryQueryStore::default()
        }),
        Box::new(playlist_store.clone()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );

    let runtime = mock_runtime(MockRuntime {
        playback,
        library,
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        settings: Box::new(settings_store),
        playlists: Box::new(playlist_store),
        session_views: views,
        tag_edits: Box::new(FakeTagEdits::new()),
        ..Default::default()
    });

    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());
    let row = signal(String::new());
    let row_line = row;
    let tool_layout = signal(String::new());
    let tool_layout_line = tool_layout;
    let stored_profile = signal(String::new());
    let stored_language = signal(String::new());
    let stored_language_line = stored_language;
    let commits = signal(0_usize);
    let commits_line = commits;
    let session = signal(String::new());
    let session_line = session;
    let profile_read = signal(String::new());
    let profile_line = profile_read;
    let nav = state.nav;

    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_shell::install(
            model,
            riff_gui::composition::surfaces(),
        ))
        .child(
            text(move || {
                let view = state.sidebar.get();
                format!(
                    "sidebar {} {} {} {} {} smart {} playlists {}",
                    view.tracks,
                    view.artists,
                    view.albums,
                    view.genres,
                    view.folder_roots,
                    view.smart_lists
                        .iter()
                        .find(|(k, _)| *k == SmartPlaylistKind::Favorites)
                        .map_or(0, |(_, n)| *n),
                    view.playlists
                        .iter()
                        .map(|row| format!("{}({})", row.name, row.tracks))
                        .collect::<Vec<_>>()
                        .join(","),
                )
            })
            .test_id("sidebar-view"),
        )
        .child(text(move || format!("nav {:?}", nav.get())).test_id("nav-view"))
        .child(text(move || session_line.get()).test_id("session-view"))
        .child(text(move || profile_line.get()).test_id("load-view"))
        .child(
            button()
                .test_id("read-store")
                .on_press(move || {
                    let count = shared_calls_read
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .len();
                    commits.set(count);
                    let settings = shared_row_read
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let scalars = settings.scalars.clone();
                    stored_profile.set(format!("store-load-profile {}", scalars.load_profile));
                    stored_language.set(format!("store-language {}", scalars.language));
                    row.set(geometry_text(WindowGeometry {
                        x: scalars.window_x,
                        y: scalars.window_y,
                        width: scalars.window_width,
                        height: scalars.window_height,
                        maximized: scalars.window_maximized,
                    }));
                    tool_layout.set(format!(
                        "tool-layout {} {} {} {} {}",
                        scalars.left_tool_order,
                        scalars.left_tool_active,
                        scalars.left_tool_open,
                        scalars.properties_open,
                        scalars.right_tool_active
                    ));
                })
                .child(text("read store")),
        )
        .child(
            button()
                .test_id("read-session")
                .on_press(move || {
                    let library = library_read.lock_or_recover();
                    session.set(format!(
                        "session {:?} {:?} {:?}",
                        library.view_mode, library.browse_mode, library.library_section
                    ));
                })
                .child(text("read session")),
        )
        .child(
            button()
                .test_id("read-load-profile")
                .on_press(move || {
                    profile_read.set(format!(
                        "load-profile {:?}",
                        profile_library_read.lock_or_recover().load_prefs.profile
                    ));
                })
                .child(text("read load profile")),
        )
        .child(
            button()
                .test_id("toast-push")
                .on_press(move || {
                    riff_gui_bridge::toasts::push(
                        state,
                        riff_backend::app::events::NoticeSeverity::Error,
                        "Playback error",
                        "the stage says no".to_owned(),
                    );
                })
                .child(text("toast")),
        )
        .child(text(move || row_line.get()).test_id("store-geometry"))
        .child(text(move || tool_layout_line.get()).test_id("store-tool-layout"))
        .child(text(move || stored_profile.get()).test_id("store-load-profile"))
        .child(text(move || stored_language_line.get()).test_id("store-language"))
        .child(
            text(|| {
                riff_gui_model::i18n::tr(
                    riff_backend::domain::messages::ModelKey::SettingsPageLanguage,
                )
            })
            .test_id("language-probe"),
        )
        .child(
            text(|| {
                riff_gui_model::i18n::tr_plural(
                    riff_backend::domain::messages::CommonKey::TrackCount,
                    2,
                    &[],
                )
            })
            .test_id("language-plural-probe"),
        )
        .child(text(move || format!("commits {}", commits_line.get())).test_id("commit-count"))
        .child(
            text(move || {
                let palette = state.palette.get();
                format!(
                    "appearance {:?} dark {} contrast {}",
                    state.appearance.get(),
                    palette.dark,
                    palette.high_contrast
                )
            })
            .test_id("appearance-view"),
        )
}

/// The language probe over an English OS: choosing a row applies the
/// dictionary at once, marks that row, and lands the tag in the store row;
/// Follow system clears the stored tag and returns to the OS locale.
#[test]
fn choosing_a_language_applies_it_persists_it_and_marks_its_row() {
    let mut config = EngineConfig::new(crate::windowed_root::<ShellProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    let english = nsh_core::platform::Locale::parse("en").expect("the test locale parses");
    config.environment.locale = english;
    config.environment.locale_settings = nsh_core::platform::LocaleSettings::of(english);
    config.environment.locale_settings.languages =
        nsh_core::platform::Languages::parse(["en"]).expect("the preferred languages parse");
    config.viewport = size(px(1280.0), px(800.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings").unwrap();
    app.press("id:settings-page-language").unwrap();
    app.wait_for("id:settings-language").unwrap();

    assert_eq!(text_of(&app, "id:settings-title"), "Language");
    assert_eq!(text_of(&app, "id:language-plural-probe"), "2 tracks");
    assert!(
        app.screen()
            .accessibility_state("id:settings-language-follow-system")
            .unwrap()
            .selected,
        "a fresh profile selects Follow system"
    );
    assert!(
        !app.screen()
            .accessibility_state("id:settings-language-pl")
            .unwrap()
            .selected
    );

    app.press("id:settings-language-pl").unwrap();
    app.wait_until(
        "choosing Polish repaints the Settings title in Polish",
        Duration::from_secs(2),
        |screen| id_text(screen, "id:settings-title").as_deref() == Some("Język"),
    )
    .expect("the title switches to Polish");
    app.wait_until(
        "the counted message in the probe uses Polish plural rules",
        Duration::from_secs(2),
        |screen| id_text(screen, "id:language-plural-probe").as_deref() == Some("2 utwory"),
    )
    .expect("plural text follows the selected language");
    assert!(
        app.screen()
            .accessibility_state("id:settings-language-pl")
            .unwrap()
            .selected
    );
    assert!(
        !app.screen()
            .accessibility_state("id:settings-language-follow-system")
            .unwrap()
            .selected
    );
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:store-language pl")
        .expect("the chosen tag lands in the scalar row");

    app.press("id:settings-language-follow-system").unwrap();
    app.wait_until(
        "Follow system returns the title to English",
        Duration::from_secs(2),
        |screen| id_text(screen, "id:settings-title").as_deref() == Some("Language"),
    )
    .expect("the title switches back to English");
    assert!(
        app.screen()
            .accessibility_state("id:settings-language-follow-system")
            .unwrap()
            .selected
    );
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_until(
        "Follow system stores an empty tag",
        Duration::from_secs(2),
        |screen| id_text(screen, "id:store-language").as_deref() == Some("store-language "),
    )
    .expect("the stored tag clears");
    app.wait_until(
        "Follow system restores the English counted message",
        Duration::from_secs(2),
        |screen| id_text(screen, "id:language-plural-probe").as_deref() == Some("2 tracks"),
    )
    .expect("plural text returns to English");
}

/// A stored language wins over the OS locale on the first committed frame.
#[test]
fn a_stored_language_is_in_force_on_the_first_committed_frame() {
    let mut config = EngineConfig::new(crate::windowed_root::<ShellLanguageProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    let english = nsh_core::platform::Locale::parse("en").expect("the test locale parses");
    config.environment.locale = english;
    config.environment.locale_settings = nsh_core::platform::LocaleSettings::of(english);
    config.environment.locale_settings.languages =
        nsh_core::platform::Languages::parse(["en"]).expect("the preferred languages parse");
    let mut app = Headless::start(config).unwrap();
    let first_texts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&first_texts);
    let mut first = true;
    app.observe(move |_step, batch| {
        if !first {
            return;
        }
        first = false;
        let mut texts = sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for item in &batch.items {
            if let nsh_core::MountItem::Text { text, .. } = item {
                texts.push(text.text.clone());
            }
        }
    });
    app.first_render().unwrap();
    let texts = first_texts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(
        texts.iter().any(|text| text == "Język"),
        "the stored Polish language is already in force on the first committed frame: {texts:?}"
    );
    assert!(
        !texts.iter().any(|text| text == "Language"),
        "the first committed frame never shows the OS English word: {texts:?}"
    );
}

/// The persist probe: a store with no saved frame on the default Dark
/// appearance, over a headless desktop window the shell reports.
#[component]
pub(crate) fn ShellProbeApp() -> impl IntoElement {
    probe(None, 0)
}

/// The restore probe: a store carrying [`RESTORED_FRAME`], which the shell
/// must put back onto the headless window at mount.
#[component]
pub(crate) fn ShellRestoreProbeApp() -> impl IntoElement {
    probe(Some(RESTORED_FRAME), 0)
}

/// The load-profile probe: a store carrying the Full Background load
/// profile, which a restart must hydrate into the library session.
#[component]
pub(crate) fn ShellLoadProfileProbeApp() -> impl IntoElement {
    probe_full(None, 0, None, 3, "")
}

/// The language probe: a store that already holds Polish as the chosen
/// language while the OS locale is English.
#[component]
pub(crate) fn ShellLanguageProbeApp() -> impl IntoElement {
    probe_full(None, 0, None, 1, "pl")
}

/// The tool-layout probe: a store carrying a folded left pane, Playlists
/// active, and an order with an unknown id, a duplicate and a missing
/// available tab. Launch must restore the active tab and fold, and normalize
/// the order to the tabs available now: Playlists, Library, Smart Lists.
#[component]
pub(crate) fn ShellToolLayoutProbeApp() -> impl IntoElement {
    probe_with(
        None,
        0,
        Some(ToolLayoutSeed {
            order: "playlists,duplicates,library,library,bogus",
            active: "playlists",
            open: false,
            properties: false,
            right_active: "properties",
        }),
    )
}
/// The drag-reordered probe: the order a committed rail reorder leaves in
/// the scalar row, mounted fresh to prove a restart restores it with the
/// active tab and pane state intact.
#[component]
pub(crate) fn ShellReorderedToolLayoutProbeApp() -> impl IntoElement {
    probe_with(
        None,
        0,
        Some(ToolLayoutSeed {
            order: "settings,library,smart_lists,playlists,duplicates,flagged",
            active: "library",
            open: true,
            properties: false,
            right_active: "properties",
        }),
    )
}

/// The Smart Lists probe: a store restoring Smart Lists active with its pane
/// open. Launch must open the default built-in list on the stage.
#[component]
pub(crate) fn ShellToolLayoutSmartListsProbeApp() -> impl IntoElement {
    probe_with(
        None,
        0,
        Some(ToolLayoutSeed {
            order: "library,smart_lists,playlists,duplicates,settings",
            active: "smart_lists",
            open: true,
            properties: false,
            right_active: "properties",
        }),
    )
}

/// The fallback probe: all stored order and active ids are unavailable at
/// this point, so the rail falls back to the default order and Library, with
/// the folded pane restored from the store.
#[component]
pub(crate) fn ShellToolLayoutFallbackProbeApp() -> impl IntoElement {
    probe_with(
        None,
        0,
        Some(ToolLayoutSeed {
            order: "  ,bogus,,unknown ",
            active: "unknown",
            open: false,
            properties: false,
            right_active: "properties",
        }),
    )
}

/// The Properties-open probe: a store restoring Properties open beside the
/// Library tab's open pane. Launch must show the pane before first paint.
#[component]
pub(crate) fn ShellPropertiesOpenProbeApp() -> impl IntoElement {
    probe_with(
        None,
        0,
        Some(ToolLayoutSeed {
            order: "library,smart_lists,playlists",
            active: "library",
            open: true,
            properties: true,
            right_active: "properties",
        }),
    )
}

/// The Fidelity-open probe: a store restoring Fidelity as the active right
/// tab with the right pane open. Launch must show the Fidelity pane before
/// first paint, never Properties.
#[component]
pub(crate) fn ShellFidelityOpenProbeApp() -> impl IntoElement {
    probe_with(
        None,
        0,
        Some(ToolLayoutSeed {
            order: "library,smart_lists,playlists",
            active: "library",
            open: true,
            properties: true,
            right_active: "fidelity",
        }),
    )
}

/// The Fidelity-folded probe: Fidelity is the active right tab while the
/// shared right pane stays folded.
#[component]
pub(crate) fn ShellFidelityFoldedProbeApp() -> impl IntoElement {
    probe_with(
        None,
        0,
        Some(ToolLayoutSeed {
            order: "library,smart_lists,playlists",
            active: "library",
            open: true,
            properties: false,
            right_active: "fidelity",
        }),
    )
}

/// The unknown-right-tab probe: an unavailable stored id falls back to
/// Properties, with the stored open pane still restored.
#[component]
pub(crate) fn ShellUnknownRightToolProbeApp() -> impl IntoElement {
    probe_with(
        None,
        0,
        Some(ToolLayoutSeed {
            order: "library,smart_lists,playlists",
            active: "library",
            open: true,
            properties: true,
            right_active: "future_tab",
        }),
    )
}

/// The restored-Duplicates probe: a store carrying Duplicates active with
/// its pane open, so launch must restore the split duplicate stage.
#[component]
pub(crate) fn ShellToolLayoutDuplicatesProbeApp() -> impl IntoElement {
    probe_with(
        None,
        0,
        Some(ToolLayoutSeed {
            order: "library,smart_lists,playlists,duplicates,settings",
            active: "duplicates",
            open: true,
            properties: false,
            right_active: "properties",
        }),
    )
}

/// The restored-Settings probe: a store carrying Settings active with its
/// pane open, so launch must restore the Settings stage on its Library page.
#[component]
pub(crate) fn ShellToolLayoutSettingsProbeApp() -> impl IntoElement {
    probe_with(
        None,
        0,
        Some(ToolLayoutSeed {
            order: "library,smart_lists,playlists,duplicates,settings",
            active: "settings",
            open: true,
            properties: false,
            right_active: "properties",
        }),
    )
}

/// The restored-Settings probe with the left pane folded.
#[component]
pub(crate) fn ShellToolLayoutSettingsFoldedProbeApp() -> impl IntoElement {
    probe_with(
        None,
        0,
        Some(ToolLayoutSeed {
            order: "library,smart_lists,playlists,duplicates,settings",
            active: "settings",
            open: false,
            properties: false,
            right_active: "properties",
        }),
    )
}

/// The appearance probe: a store carrying Light High Contrast while the OS
/// scheme is dark. Restoring the persisted mode must win over both the
/// frontend's Dark default and the environment.
#[component]
pub(crate) fn ShellAppearanceProbeApp() -> impl IntoElement {
    probe(None, 4)
}

/// The System probe: a store carrying the System appearance, which must
/// resolve from the platform scheme and follow it while it runs.
#[component]
pub(crate) fn ShellSystemAppearanceProbeApp() -> impl IntoElement {
    probe(None, 2)
}

#[test]
fn space_toggles_playback_over_the_shell() {
    let mut app = Headless::start(desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.wait_for("label:Shuffle play").unwrap();

    app.press_key("space").unwrap();
    app.wait_for("label:Pause").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("label:Play").unwrap();
}

/// The Settings → Library Background load card: all four options render,
/// Balanced is selected on a fresh store, and the copy states the profile
/// never limits playback.
#[test]
fn the_settings_library_card_shows_the_background_load_options() {
    let mut config = desktop();
    config.viewport = size(px(1280.0), px(800.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:player-bar").unwrap();

    app.press("id:rail-tab-settings").unwrap();
    app.press("id:settings-page-library").unwrap();
    app.wait_for("id:settings-library").unwrap();
    scroll_to_load_card(&mut app);
    app.wait_for("id:settings-load-profile").unwrap();

    for (id, label) in [
        ("settings-load-profile-light-segment", "Light"),
        ("settings-load-profile-balanced-segment", "Balanced"),
        ("settings-load-profile-high-segment", "High"),
        ("settings-load-profile-full-segment", "Full"),
    ] {
        app.wait_for(&format!("id:{id}")).unwrap();
        let nodes = app.screen().layout_nodes();
        assert!(
            nodes.iter().any(|node| node
                .text
                .as_ref()
                .is_some_and(|text| text.text.text == label)),
            "the {label} option renders its name"
        );
    }
    app.wait_for("text:Caps scans and analysis only — playback is never limited.")
        .expect("the card states playback is never limited");
}

/// Choosing another option writes the live LibrarySession immediately, the
/// frame-end diff-commit lands it in the store, and a fresh hydrate (a
/// "restart") restores the chosen profile.
#[test]
fn the_background_load_choice_updates_the_session_and_persists() {
    let mut config = desktop();
    config.viewport = size(px(1280.0), px(800.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:player-bar").unwrap();

    // The card's segment reads as selected through its fill; the store probe
    // below proves the choice's persisted half.
    app.press("id:rail-tab-settings").unwrap();
    app.press("id:settings-page-library").unwrap();
    app.wait_for("id:settings-library").unwrap();
    scroll_to_load_card(&mut app);
    app.wait_for("id:settings-load-profile").unwrap();
    app.press("id:settings-load-profile-full-segment").unwrap();
    app.press("id:read-load-profile").unwrap();
    app.wait_for("text:load-profile Full")
        .expect("the press moved the live session's profile before any commit ran");
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:store-load-profile 3")
        .expect("the frame-end diff-commit landed Full in the scalar row");

    // Restart: the shell over a store that carries Full hydrates Full.
    let mut restart = desktop_with_load_profile();
    restart.viewport = size(px(1280.0), px(800.0));
    let mut app = Headless::start(restart).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.press("id:settings-page-library").unwrap();
    app.wait_for("id:settings-library").unwrap();
    scroll_to_load_card(&mut app);
    app.wait_for("id:settings-load-profile").unwrap();
    app.press("id:read-load-profile").unwrap();
    app.wait_for("text:load-profile Full")
        .expect("the stored Full profile hydrates back into the session");
}

/// The settings page's vertical scroll view, stepped until the Background
/// load card is on screen: the Library page sits below the Folders card's
/// path table, so the default viewport clips it at the fold.
fn scroll_to_load_card(app: &mut Headless) {
    for _ in 0..20 {
        if app.screen().matches("id:settings-load-profile") == Ok(true) {
            return;
        }
        app.scroll("id:settings-page", px(120.0)).unwrap();
    }
    panic!("the Background load card never scrolled on screen");
}

#[test]
fn the_shell_persists_its_window_frame_through_the_settings_commit() {
    let mut app = Headless::start(desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    let state = app
        .window_state("main")
        .unwrap()
        .expect("a headless desktop has a main window");
    let expected = geometry_text(riff_gui_shell::layout::geometry_of(state.placement));

    // The first press's catch_up runs the pump ticks that settle the
    // commit; the second reads the settled row through the port.
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for(&format!("text:{expected}")).unwrap();
}

#[test]
fn the_frame_commit_is_the_shell_report_alone() {
    let mut app = Headless::start(desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    // Hydrate seeded the snapshot, the sessions rest untouched, so the one
    // scalar commit the pump can make is the shell's window-frame report.
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:commits 1").unwrap();
}

#[test]
fn the_persisted_appearance_paints_before_the_settings_screen() {
    // The store says Light High Contrast while the OS is dark: the restored
    // mode must win over the frontend's Dark default and over the
    // environment before the first settings screen is ever opened.
    let mut config = EngineConfig::new(crate::windowed_root::<ShellAppearanceProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.environment.color_scheme = nsh_core::platform::ColorScheme::Dark;
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:shell").unwrap();
    app.wait_for("text:appearance LightHighContrast dark false contrast true")
        .expect("the restored Light High Contrast palette, not Dark High Contrast");
}

#[test]
fn system_appearance_follows_an_os_scheme_change() {
    let mut config = EngineConfig::new(crate::windowed_root::<ShellSystemAppearanceProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.environment.color_scheme = nsh_core::platform::ColorScheme::Light;
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:shell").unwrap();
    app.wait_for("text:appearance System dark false contrast false")
        .expect("System starts on the light platform scheme");

    // The OS flips to dark while the app runs: the choice stays System, and
    // the palette it resolves must follow in place.
    app.set_environment("setColorScheme(dark)", |environment| {
        environment.color_scheme = nsh_core::platform::ColorScheme::Dark;
    })
    .unwrap();
    app.wait_for("text:appearance System dark true contrast false")
        .expect("System repaints dark when the OS does");

    // And back, so the subscription is live in both directions.
    app.set_environment("setColorScheme(light)", |environment| {
        environment.color_scheme = nsh_core::platform::ColorScheme::Light;
    })
    .unwrap();
    app.wait_for("text:appearance System dark false contrast false")
        .expect("System repaints light when the OS returns");
}

#[test]
fn the_sidebar_primes_on_a_settled_library() {
    let mut app = Headless::start(desktop()).unwrap();
    app.wait_for("id:sidebar-view").unwrap();

    // No LibraryChanged event ever fires in this probe: the counts the
    // readout settles on are the first tick's priming read off the mock's
    // seeded LibraryCounts, not an event's payload. The default view would
    // read all zeros and this would time out. Every section kind carries a
    // seeded answer — the library totals, the built-in smart list's total,
    // the user playlist's entry count.
    app.wait_for("text:sidebar 2 1 1 1 0 smart 4 playlists Mix(3)")
        .unwrap();
    // The Library tab is open by default and its pane shows only the five
    // Library rows: the old always-stacked sidebar is gone.
    app.wait_for("id:library-pane").unwrap();
    app.wait_for("label:All Tracks").unwrap();
    app.wait_for("label:Folders").unwrap();
    assert_eq!(
        app.screen().count("id:sidebar").unwrap_or(0),
        0,
        "the stacked sidebar test id is gone"
    );
    assert_eq!(
        app.screen().count("id:nav-list-mix").unwrap_or(0),
        0,
        "playlist rows live in the Playlists pane"
    );
    assert_eq!(
        app.screen().count("id:nav-favorites").unwrap_or(0),
        0,
        "smart-list rows live in the Smart Lists pane"
    );
    // The first-run block adds a folder directly; Settings stays beside it
    // as the typed-path fallback.
    app.wait_for("id:empty-add-music-folder").unwrap();
    app.wait_for("id:empty-open-library-settings").unwrap();
    let (list_x, list_y) = center_of(&app, "id:track-list");
    let (empty_x, empty_y) = center_of(&app, "id:track-list >> id:empty-state");
    assert!((empty_x - list_x).abs() < 1.0);
    assert!((empty_y - list_y).abs() < 1.0);

    // The Smart Lists pane carries its built-in rows and counts.
    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.wait_for("label:Favorites").unwrap();
    // The Playlists pane carries the user playlist and its count.
    app.press("id:rail-tab-playlists").unwrap();
    app.wait_for("id:playlists-pane").unwrap();
    app.wait_for("label:Mix").unwrap();
    app.wait_for("id:nav-list-mix >> text:3").unwrap();
}

/// The rail opens on Library with the 40 px strip outside the 280 px pane;
/// the tabs expose Tablist/Tab semantics, selected state and names, and every
/// left tab keeps its rotated title displayed and sized to its content.
#[test]
fn the_left_rail_opens_library_with_tab_semantics_and_measures() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:left-rail").unwrap();
    app.wait_for("id:library-pane").unwrap();
    app.wait_for("role:tablist").unwrap();
    app.wait_for("role:tab[Library]").unwrap();
    app.wait_for("role:tab[Smart Lists]").unwrap();
    app.wait_for("role:tab[Playlists]").unwrap();
    app.wait_for("role:tab[Duplicates]").unwrap();
    app.wait_for("role:tab[Settings]").unwrap();
    assert_eq!(
        app.screen().count("id:sidebar").unwrap_or(0),
        0,
        "the old always-stacked sidebar is gone"
    );
    assert!(
        app.screen().selected("id:rail-tab-library").unwrap(),
        "the Library tab is selected on first paint"
    );
    assert!(!app.screen().selected("id:rail-tab-smart-lists").unwrap());
    assert!(!app.screen().selected("id:rail-tab-playlists").unwrap());
    assert!(!app.screen().selected("id:rail-tab-duplicates").unwrap());
    assert!(!app.screen().selected("id:rail-tab-settings").unwrap());

    let rail = app.screen().id("id:left-rail").unwrap();
    let pane = app.screen().id("id:library-pane").unwrap();
    let stage = app.screen().id("id:library-stage").unwrap();
    assert_eq!(size_of(bounds_of(&app, rail)).0, 40.0, "the rail is 40 px");
    assert_eq!(
        size_of(bounds_of(&app, pane)).0,
        280.0,
        "the pane is 280 px"
    );
    let (rail_left, _, rail_right, _) = bounds_of(&app, rail);
    let (pane_left, _, pane_right, _) = bounds_of(&app, pane);
    let (stage_left, ..) = bounds_of(&app, stage);
    assert!(rail_left < pane_left, "the rail sits outside the pane");
    assert!(
        rail_right <= pane_left + 0.5,
        "the rail's right edge {rail_right} meets the pane's left {pane_left}"
    );
    assert!(
        pane_right <= stage_left + 0.5,
        "the pane narrows the stage in flow: {} <= {stage_left}",
        pane_right
    );

    let active = app.screen().id("id:rail-tab-library").unwrap();
    let inactive = app.screen().id("id:rail-tab-smart-lists").unwrap();
    let active_size = size_of(bounds_of(&app, active));
    assert_eq!(active_size.0, 32.0, "the active tab keeps its 32 px width");
    let preferred_height = content_tab_height(&app, "rail-tab-library", "Library");
    let min_height = preferred_height
        - 2.0
            * (riff_gui_theme::tokens::TOOL_TAB_PAD_Y - riff_gui_theme::tokens::TOOL_TAB_PAD_MIN_Y);
    assert!(
        active_size.1 >= min_height - 0.5 && active_size.1 <= preferred_height + 0.5,
        "the active tab is {} px tall, following its label content within the adaptive padding range [{min_height}, {preferred_height}]",
        active_size.1
    );
    let inactive_size = size_of(bounds_of(&app, inactive));
    assert_eq!(
        inactive_size.0, 32.0,
        "an inactive tab keeps its 32 px width"
    );
    let preferred_inactive = content_tab_height(&app, "rail-tab-smart-lists", "Smart Lists");
    let min_inactive = preferred_inactive
        - 2.0
            * (riff_gui_theme::tokens::TOOL_TAB_PAD_Y - riff_gui_theme::tokens::TOOL_TAB_PAD_MIN_Y);
    assert!(
        inactive_size.1 >= min_inactive - 0.5 && inactive_size.1 <= preferred_inactive + 0.5,
        "an inactive tab is {} px tall, following its label content within the adaptive padding range [{min_inactive}, {preferred_inactive}]",
        inactive_size.1
    );
    for (id, label) in [
        ("rail-tab-library", "Library"),
        ("rail-tab-smart-lists", "Smart Lists"),
        ("rail-tab-playlists", "Playlists"),
        ("rail-tab-duplicates", "Duplicates"),
        ("rail-tab-flagged-tracks", "Flagged Tracks"),
        ("rail-tab-settings", "Settings"),
    ] {
        assert_eq!(
            app.screen()
                .count(&format!("id:{id} >> text:{label}"))
                .unwrap_or(0),
            1,
            "{label}: every left tab shows its title"
        );
    }

    let duplicates_y = rail_tab_y(&app, "rail-tab-duplicates");
    let flagged_y = rail_tab_y(&app, "rail-tab-flagged-tracks");
    let settings_y = rail_tab_y(&app, "rail-tab-settings");
    assert!(
        duplicates_y < flagged_y && flagged_y < settings_y,
        "Settings is the sixth left tab by default, after Flagged Tracks: {duplicates_y} < {flagged_y} < {settings_y}"
    );
    let settings = size_of(bounds_of(
        &app,
        app.screen().id("id:rail-tab-settings").unwrap(),
    ));
    let preferred_settings = content_tab_height(&app, "rail-tab-settings", "Settings");
    let min_settings = preferred_settings
        - 2.0
            * (riff_gui_theme::tokens::TOOL_TAB_PAD_Y - riff_gui_theme::tokens::TOOL_TAB_PAD_MIN_Y);
    assert_eq!(settings.0, 32.0, "the Settings tab keeps its 32 px width");
    assert!(
        settings.1 >= min_settings - 0.5 && settings.1 <= preferred_settings + 0.5,
        "the Settings tab is {} px tall, following its label content within the adaptive padding range [{min_settings}, {preferred_settings}]",
        settings.1
    );
}

/// Clicking an inactive tab activates it, opens its pane and switches the
/// stage in one action; clicking the active tab only folds its pane.
#[test]
fn clicking_rail_tabs_switches_or_folds_in_one_action() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:library-pane").unwrap();

    app.press("id:rail-tab-library").unwrap();
    app.wait_for_gone("id:library-pane", Duration::from_secs(2))
        .expect("the active tab folds the pane");
    assert!(app.screen().selected("id:rail-tab-library").unwrap());

    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane")
        .expect("an inactive tab opens its pane");
    app.wait_for("text:/open: Some.SmartList.RecentlyAdded../")
        .expect("the Smart Lists tab defaults to the first built-in list");
    app.wait_for("id:smart-list-stage").unwrap();

    app.press("id:rail-tab-playlists").unwrap();
    app.wait_for("id:playlists-pane").unwrap();
    app.wait_for("text:/open: Some.Playlist../")
        .expect("the Playlists tab defaults to the first playlist");
    app.wait_for("id:playlist-list").unwrap();
    app.wait_for("id:nav-list-mix >> text:3").unwrap();
}

/// Each tab remembers its own stage selection for the session.
#[test]
fn rail_tabs_remember_their_stage_selection() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:library-pane").unwrap();

    app.press("id:nav-artists").unwrap();
    app.wait_for("text:/library_section: Artists/").unwrap();
    app.wait_for("id:column-artists").unwrap();

    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.press("id:nav-favorites").unwrap();
    app.wait_for("text:/open: Some.SmartList.Favorites../")
        .unwrap();

    app.press("id:rail-tab-library").unwrap();
    app.wait_for("text:/library_section: Artists/")
        .expect("Library returns to its remembered browse row");
    app.wait_for("id:column-artists").unwrap();

    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("text:/open: Some.SmartList.Favorites../")
        .expect("Smart Lists returns to its remembered list");
}

/// A fresh mount over a Settings store carrying a saved tool layout restores
/// the active tab, the folded pane and the normalized tab order before the
/// first paint. Unknown ids and duplicates leave the order, missing known
/// tabs are appended, and an untouched mount commits nothing beyond the
/// shell's own window frame.
#[test]
fn the_persisted_tool_layout_restores_active_tab_fold_and_order() {
    let mut config = EngineConfig::new(crate::windowed_root::<ShellToolLayoutProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:shell").unwrap();
    app.wait_for("id:rail-tab-playlists").unwrap();

    assert!(
        app.screen().selected("id:rail-tab-playlists").unwrap(),
        "the stored active tab is selected before first paint"
    );
    assert!(
        !app.screen().matches("id:playlists-pane").unwrap(),
        "the stored folded left pane stays folded"
    );
    app.wait_for("id:playlist-stage")
        .expect("the active Playlists tab restores its first playlist on the stage");

    let playlists_y = rail_tab_y(&app, "rail-tab-playlists");
    let duplicates_y = rail_tab_y(&app, "rail-tab-duplicates");
    let library_y = rail_tab_y(&app, "rail-tab-library");
    let smart_y = rail_tab_y(&app, "rail-tab-smart-lists");
    let settings_y = rail_tab_y(&app, "rail-tab-settings");
    assert!(
        playlists_y < duplicates_y
            && duplicates_y < library_y
            && library_y < smart_y
            && smart_y < settings_y,
        "the normalized order puts Playlists first, then the now-known Duplicates, then Library, Smart Lists and Settings: {playlists_y} {duplicates_y} {library_y} {smart_y} {settings_y}"
    );

    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:commits 1")
        .expect("hydrating a normalized layout must not itself commit");
    app.wait_for(
        "text:tool-layout playlists,duplicates,library,library,bogus playlists false false properties",
    )
    .expect("a resting mount leaves the stored layout row untouched");
}

/// Restoring an active Smart Lists tab opens its default built-in list
/// before the pane and stage settle, with the pane open as stored.
#[test]
fn the_persisted_active_smart_lists_tab_restores_its_default_list() {
    let mut config = EngineConfig::new(crate::windowed_root::<ShellToolLayoutSmartListsProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:shell").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    assert!(app.screen().selected("id:rail-tab-smart-lists").unwrap());
    app.wait_for("text:/open: Some.SmartList.RecentlyAdded../")
        .expect("the Smart Lists tab defaults to the first built-in list");
    app.wait_for("id:smart-list-stage").unwrap();
}

/// An order whose ids are all unavailable at this point and an active id
/// naming a later tab both fall back to the defaults: the default rail order
/// and Library active, with the stored folded pane still restored.
#[test]
fn an_unusable_stored_tool_layout_falls_back_to_the_defaults() {
    let mut config = EngineConfig::new(crate::windowed_root::<ShellToolLayoutFallbackProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:shell").unwrap();
    app.wait_for("id:rail-tab-library").unwrap();

    assert!(
        app.screen().selected("id:rail-tab-library").unwrap(),
        "an unknown active id falls back to Library"
    );
    assert!(
        !app.screen().matches("id:library-pane").unwrap(),
        "the valid folded pane value still restores"
    );
    let library_y = rail_tab_y(&app, "rail-tab-library");
    let smart_y = rail_tab_y(&app, "rail-tab-smart-lists");
    let playlists_y = rail_tab_y(&app, "rail-tab-playlists");
    let duplicates_y = rail_tab_y(&app, "rail-tab-duplicates");
    let settings_y = rail_tab_y(&app, "rail-tab-settings");
    assert!(
        library_y < smart_y
            && smart_y < playlists_y
            && playlists_y < duplicates_y
            && duplicates_y < settings_y,
        "a malformed order falls back to the full default order: {library_y} {smart_y} {playlists_y} {duplicates_y} {settings_y}"
    );
}

/// Restoring Duplicates as the active tab restores the split pane and stage.
#[test]
fn the_persisted_active_duplicates_tab_restores_its_stage() {
    let mut config = EngineConfig::new(crate::windowed_root::<ShellToolLayoutDuplicatesProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:shell").unwrap();
    app.wait_for("id:duplicates-pane").unwrap();
    app.wait_for("id:duplicate-stage").unwrap();
    assert!(app.screen().selected("id:rail-tab-duplicates").unwrap());
    assert_eq!(app.screen().count("id:library-pane").unwrap_or(0), 0);
}

/// Changing the active left tab, folding it and unfolding it each land in
/// the scalar row through the frame-end Preferences diff — one commit per
/// settled change, with no per-event store write.
#[test]
fn changing_the_active_tab_and_folding_the_pane_commit_the_tool_layout() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:library-pane").unwrap();

    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:commits 1")
        .expect("the resting shell commits only its window frame");

    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for(
        "text:tool-layout library,smart_lists,playlists,duplicates,flagged,settings smart_lists true false properties",
    )
    .expect("the active tab and normalized order commit at frame end");
    app.wait_for("text:commits 2")
        .expect("one settled tab switch is one commit");

    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for_gone("id:smart-lists-pane", Duration::from_secs(2))
        .expect("clicking the active tab folds the pane");
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for(
        "text:tool-layout library,smart_lists,playlists,duplicates,flagged,settings smart_lists false false properties",
    )
    .expect("the fold commits the open flag");
    app.wait_for("text:commits 3")
        .expect("one settled fold is one commit");

    app.press_key("ctrl+b").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for(
        "text:tool-layout library,smart_lists,playlists,duplicates,flagged,settings smart_lists true false properties",
    )
    .expect("Ctrl+B unfolds and commits the open flag back");
    app.wait_for("text:commits 4")
        .expect("one settled unfold is one commit");
}

/// Ctrl+B toggles the left pane without changing the active tab or stage.
#[test]
fn ctrl_b_toggles_the_left_pane_without_changing_the_active_tab() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:library-pane").unwrap();
    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-list-stage").unwrap();

    app.press_key("ctrl+b").unwrap();
    app.wait_for_gone("id:smart-lists-pane", Duration::from_secs(2))
        .expect("Ctrl+B folds the pane");
    app.wait_for("text:/open: Some.SmartList.RecentlyAdded../")
        .expect("Ctrl+B leaves the active tab and stage alone");
    app.wait_for("id:smart-list-stage").unwrap();
    assert!(app.screen().selected("id:rail-tab-smart-lists").unwrap());

    app.press_key("ctrl+b").unwrap();
    app.wait_for("id:smart-lists-pane")
        .expect("Ctrl+B reopens the pane");
}

/// Ctrl+K (and typing in the field) activates the Library tab and lands the
/// filtered listing without changing the pane's folded state.
#[test]
fn ctrl_k_activates_library_and_keeps_the_pane_folded_state() {
    let mut app = start_browse();
    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();

    app.type_text("id:search", "neon").unwrap();
    app.wait_for("id:track-list")
        .expect("typing lands the filtered Library listing");
    app.wait_for("text:Neon One").unwrap();
    assert!(
        app.screen().selected("id:rail-tab-library").unwrap(),
        "typing activates the Library tab"
    );
    app.wait_for("id:library-pane")
        .expect("the open pane stays open");

    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.press_key("ctrl+b").unwrap();
    app.wait_for_gone("id:smart-lists-pane", Duration::from_secs(2))
        .unwrap();
    app.press_key("ctrl+k").unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:Neon One").unwrap();
    assert!(
        app.screen().selected("id:rail-tab-library").unwrap(),
        "Ctrl+K activates the Library tab"
    );
    assert_eq!(
        app.screen().count("id:library-pane").unwrap_or(0),
        0,
        "Ctrl+K leaves the folded pane folded"
    );
}

/// Now Playing is a stage override, not a tab: opening it keeps the active
/// tab and pane, closing returns to that tab's view, and activating another
/// tab exits it.
#[test]
fn now_playing_keeps_the_active_tab_and_tab_switch_exits_it() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:library-pane").unwrap();
    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-list-stage").unwrap();

    app.press("id:now-playing-toggle").unwrap();
    app.wait_for("id:now-playing").unwrap();
    assert!(
        app.screen().selected("id:rail-tab-smart-lists").unwrap(),
        "Now Playing keeps the active tab selected"
    );
    app.wait_for("id:smart-lists-pane").unwrap();

    app.press("id:now-playing-close").unwrap();
    app.wait_for("id:smart-list-stage")
        .expect("closing Now Playing returns to the active tab's view");
    app.wait_for("text:/open: Some.SmartList.RecentlyAdded../")
        .expect("the active tab's remembered selection survives");

    app.press("id:now-playing-toggle").unwrap();
    app.wait_for("id:now-playing").unwrap();
    app.press("id:rail-tab-library").unwrap();
    app.wait_for_gone("id:now-playing", Duration::from_secs(2))
        .expect("activating another tab exits Now Playing");
    app.wait_for("id:track-list")
        .expect("the newly active tab's view lands");
    app.wait_for("text:/open: None/").unwrap();
}

/// Enter and Space on a focused rail tab follow the click rules.
#[test]
fn enter_and_space_on_a_focused_rail_tab_follow_the_click_rules() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:library-pane").unwrap();

    for _ in 0..=11 {
        app.press_key("down").unwrap();
    }
    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("id:smart-lists-pane")
        .expect("Enter activates the focused inactive tab");
    app.wait_for("text:/open: Some.SmartList.RecentlyAdded../")
        .unwrap();
    assert!(app.screen().selected("id:rail-tab-smart-lists").unwrap());

    app.press_key("enter").unwrap();
    app.wait_for_gone("id:smart-lists-pane", Duration::from_secs(2))
        .expect("Enter on the active tab folds its pane");
    app.wait_for("id:smart-list-stage")
        .expect("the stage stays on the active tab's view");

    app.press_key("space").unwrap();
    app.wait_for("id:smart-lists-pane")
        .expect("Space on the active tab reopens its pane");
}

/// The single cursor walks the chrome, the rail, the pane and the stage:
/// Right enters the open pane's first row, another Right its stage, and
/// Left returns the way it came.
#[test]
fn the_traversal_walks_the_rail_pane_and_stage() {
    let (mut app, borders) = ring_probe();
    let ring = ring_color(riff_gui_theme::Palette::dark());

    for _ in 0..=11 {
        app.press_key("down").unwrap();
    }
    let library_tab = app.screen().id("id:rail-tab-library").unwrap();
    assert_eq!(
        top_border(&borders, library_tab),
        ring,
        "the twelfth Down lands on the rail's first tab"
    );

    app.press_key("right").unwrap();
    let all_tracks = app.screen().id("id:nav-all-tracks").unwrap();
    assert_eq!(
        top_border(&borders, all_tracks),
        ring,
        "Right enters the open pane's first row"
    );

    app.press_key("right").unwrap();
    let first_row = app.screen().id("id:track-row >> nth=0").unwrap();
    assert_eq!(
        top_border(&borders, first_row),
        ring,
        "Right enters the stage's first row"
    );

    app.press_key("left").unwrap();
    assert_eq!(
        top_border(&borders, all_tracks),
        ring,
        "Left returns to the pane row"
    );
    app.press_key("left").unwrap();
    assert_eq!(
        top_border(&borders, library_tab),
        ring,
        "Left returns to the rail tab"
    );
}

/// A folded pane or a tab with fewer rows normalizes the pane cursor, so a
/// hidden row can never keep the ring.
#[test]
fn a_folded_pane_and_shrinking_tabs_normalize_the_pane_cursor() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:library-pane").unwrap();
    let borders = border_observer(&mut app);
    let ring = ring_color(riff_gui_theme::Palette::dark());

    for _ in 0..=11 {
        app.press_key("down").unwrap();
    }
    app.press_key("right").unwrap();
    for _ in 0..4 {
        app.press_key("down").unwrap();
    }
    let folders = app.screen().id("id:nav-folders").unwrap();
    assert_eq!(top_border(&borders, folders), ring);

    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    let favorites = app.screen().id("id:nav-favorites").unwrap();
    assert_eq!(
        top_border(&borders, favorites),
        ring,
        "the pane cursor clamps onto the new tab's last row"
    );

    app.press("id:rail-tab-playlists").unwrap();
    app.wait_for("id:playlists-pane").unwrap();
    let mix = app.screen().id("id:nav-list-mix").unwrap();
    assert_eq!(
        top_border(&borders, mix),
        ring,
        "one playlist clamps the cursor to its single row"
    );

    app.press("id:rail-tab-playlists").unwrap();
    app.wait_for_gone("id:playlists-pane", Duration::from_secs(2))
        .unwrap();
    app.press_key("down").unwrap();
    let search = app.screen().id("id:search").unwrap();
    assert_eq!(
        top_border(&borders, search),
        ring,
        "a folded pane clears the hidden pane cursor"
    );
}

/// The selection: the artists row's press lands the egui
/// `land_on_library` field set on the session, and the row's band paints
/// the egui selected fill while the other rows stay bare. Both facts
/// survive the pump's ticks — a selection write mutates no store, so the
/// write travels through the nav signal alone.
#[test]
fn a_selection_write_lands_the_land_on_library_field_set() {
    let mut app = Headless::start(desktop()).unwrap();
    app.wait_for("id:sidebar-view").unwrap();

    app.press("id:nav-artists").unwrap();
    app.wait_for("text:/library_section: Artists/")
        .expect("the nav signal carries the selection");

    app.press("id:read-session").unwrap();
    app.wait_for("text:session Library Library Artists")
        .expect("the session holds the land_on_library field set");

    let artists = app.screen().view_style("id:nav-artists").unwrap();
    let genres = app.screen().view_style("id:nav-genres").unwrap();
    assert!(
        artists.is_some_and(|style| style.background_color.is_some()),
        "the active row's band paints"
    );
    assert!(
        genres.is_none_or(|style| style.background_color.is_none()),
        "an inactive row paints no band"
    );

    // A second selection moves the band with it.
    app.press("id:nav-genres").unwrap();
    app.wait_for("text:/library_section: Genres/").unwrap();
    let artists = app.screen().view_style("id:nav-artists").unwrap();
    let genres = app.screen().view_style("id:nav-genres").unwrap();
    assert!(
        artists.is_none_or(|style| style.background_color.is_none()),
        "the old row's band drops"
    );
    assert!(
        genres.is_some_and(|style| style.background_color.is_some()),
        "the new row's band paints"
    );
}

/// The traversal: the arrows walk the chrome ring into the sidebar's rows
/// and Enter activates the focused row, exactly the row's own press. The
/// active section is visible after traversal — the band followed the
/// activation.
#[test]
fn arrows_reach_every_section_and_enter_activates() {
    let mut app = Headless::start(desktop()).unwrap();
    app.wait_for("id:sidebar-view").unwrap();

    // From nothing: the eleven chrome slots (Search, Info, Previous, Play,
    // Next, Shuffle, Repeat, Queue, Mute, Expand, Shortcuts), then the
    // rail's first tab, then Right into the pane — All Tracks — then Down to
    // Artists.
    for _ in 0..11 {
        app.press_key("down").unwrap();
    }
    app.press_key("down").unwrap();
    app.press_key("right").unwrap();
    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:/library_section: Artists/")
        .expect("Enter activated the focused row");
    app.press("id:read-session").unwrap();
    app.wait_for("text:session Library Library Artists")
        .unwrap();

    // Space activates a focused row the same way — and must not toggle
    // playback while a row holds the traversal focus.
    app.press_key("down").unwrap();
    app.press_key("down").unwrap();
    app.press_key("space").unwrap();
    app.wait_for("text:/library_section: Genres/").unwrap();

    // Stepping back up leaves the rows and the chrome keeps its slots.
    app.press_key("up").unwrap();
    app.press_key("up").unwrap();
    app.press_key("up").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:/library_section: AllTracks/").unwrap();
}

/// A toast appends the twelfth chrome slot: twelve Downs land on Toast,
/// Enter dismisses the newest card, and the cursor clamps back to Shortcuts.
#[test]
fn the_toast_slot_follows_the_stack_and_enter_dismisses() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:toast-push").unwrap();
    app.wait_for("id:toast-card").unwrap();

    for _ in 0..12 {
        app.press_key("down").unwrap();
    }
    app.press_key("enter").unwrap();
    app.wait_for_gone("id:toast-card", Duration::from_secs(2))
        .unwrap();
    assert_eq!(app.screen().count("id:toast-card").unwrap(), 0);

    app.press_key("enter").unwrap();
    app.wait_for("id:shortcut-sheet")
        .expect("the clamped cursor's next Enter opens the shortcuts sheet");
}

/// With no toast, the last chrome slot is Shortcuts: eleven Downs and Enter
/// open the shortcuts sheet, never a phantom Toast slot.
#[test]
fn an_empty_stack_leaves_the_last_chrome_slot_at_shortcuts() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    for _ in 0..11 {
        app.press_key("down").unwrap();
    }
    app.press_key("enter").unwrap();
    app.wait_for("id:shortcut-sheet").unwrap();
}

/// The active tab's press folds its pane without changing the tab, stage or
/// remembered selection; a second press reopens it. The Smart Lists fold
/// chevron is retired.
#[test]
fn the_active_tab_folds_and_opens_its_pane() {
    let mut app = Headless::start(desktop()).unwrap();
    app.wait_for("id:sidebar-view").unwrap();
    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.wait_for("text:/open: Some.SmartList.RecentlyAdded../")
        .unwrap();
    assert_eq!(
        app.screen().count("id:smart-lists-collapse").unwrap_or(0),
        0,
        "the Smart Lists fold chevron is retired"
    );

    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for_gone("id:smart-lists-pane", Duration::from_secs(2))
        .expect("the active tab folds its pane");
    app.wait_for("text:/open: Some.SmartList.RecentlyAdded../")
        .expect("the stage and remembered selection stay");
    assert!(
        app.screen().selected("id:rail-tab-smart-lists").unwrap(),
        "the folded active tab stays selected"
    );
    assert!(
        app.screen()
            .view_style("id:rail-tab-smart-lists")
            .unwrap()
            .is_some_and(|style| style.background_color.is_some()),
        "the folded active tab keeps its raised band"
    );
    assert_eq!(
        app.screen()
            .count("id:rail-tab-smart-lists >> text:Smart Lists")
            .unwrap_or(0),
        1,
        "the folded active tab keeps its visible label"
    );

    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
}

#[test]
fn the_shell_restores_the_persisted_frame_at_launch() {
    let mut app = Headless::start(desktop_restore()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.run_for(Duration::from_millis(10)).unwrap();

    let state = app
        .window_state("main")
        .unwrap()
        .expect("a headless desktop has a main window");
    assert_eq!(state.bounds.origin.x.0, RESTORED_FRAME.x.unwrap());
    assert_eq!(state.bounds.origin.y.0, RESTORED_FRAME.y.unwrap());
    assert_eq!(state.bounds.size.width.0, RESTORED_FRAME.width.unwrap());
    assert_eq!(state.bounds.size.height.0, RESTORED_FRAME.height.unwrap());
    assert_eq!(
        state.mode,
        nsh_core::desktop::WindowMode::Normal,
        "the restored frame is not maximized"
    );
}

// --- The N6 list and inspector probes ---------------------------------------

use riff_backend::app::traits::{DecodedCover, RequestedSize};
use riff_gui_bridge::rows::{RowFocus, row_of, track_row_of};
use riff_gui_components::track_row::{RowMode, TrackRowView};
use riff_gui_screens::library::list::{PREFETCH_LOOKAHEAD, PREFETCH_LOOKBACK};

/// The row-focus predicate the probes hand the row builder: a production
/// listing gets the shell's `Focus` mapped onto its slot; these probes draw
/// rows outside the traversal, so no row is ever focused.
fn outside_traversal() -> RowFocus {
    std::sync::Arc::new(|_| false)
}

/// How many rows the list probe's store carries: enough that scrolling
/// recycles every visible cell several times over, small enough that a
/// cover answer can be queued for every row.
const PROBE_ROWS: usize = 200;

/// One probe track: the id encodes its row index, so the covers mock's
/// request log can be read as row numbers. Its metadata carries every field
/// the Now Playing readout promises, so the screen and the row share one
/// fixture.
fn probe_row(i: usize) -> Track {
    let mut track = crate::test_utils::create_test_track_with_metadata(
        &format!("/music/probe/{i:03}.wav"),
        &format!("/music/probe/{i:03}.wav"),
        "Probe Artist",
        &format!("Probe {i:03}"),
        "Probe Album",
    );
    track.metadata.album_artist = Some("Probe Album Artist".to_owned());
    track.metadata.year = Some(2024);
    track.metadata.genre = Some("Probe Genre".to_owned());
    track.metadata.track_number = u32::try_from(i + 1).ok();
    track
}

/// The covers mock with handles the test can reach after the runtime moved
/// it: the request log and the answer queue share via `Arc`s.
#[derive(Clone)]
struct SharedCovers(std::sync::Arc<crate::mocks::RecordingCovers>);

impl riff_backend::app::cover_service::Covers for SharedCovers {
    fn request(&self, track_id: TrackId, path: std::path::PathBuf, size: RequestedSize) {
        self.0.request(track_id, path, size);
    }

    fn request_folder(&self, folder: &std::path::Path, size: RequestedSize) {
        self.0.request_folder(folder, size);
    }

    fn poll(&self) -> Vec<(TrackId, RequestedSize, Option<DecodedCover>)> {
        self.0.poll()
    }

    fn clear_cache(&self) {
        self.0.clear_cache();
    }

    fn poll_cache_clear(&self) -> Option<riff_backend::app::cover_service::ClearCacheOutcome> {
        self.0.poll_cache_clear()
    }
}

/// The list probe: the mock runtime under the real shell, with a
/// [`PROBE_ROWS`]-row store and a covers mock that answers every request
/// with a queued thumbnail. The extra readouts (selection, covers-request
/// count) let a test read facts the engine thread holds.
#[component]
pub(crate) fn ListProbeApp() -> impl IntoElement {
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let tracks: Vec<Track> = (0..PROBE_ROWS).map(probe_row).collect();
    let library_ids: Vec<TrackId> = tracks.iter().map(|t| t.id.clone()).collect();
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), library_ids.clone());

    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

    let covers_mock = std::sync::Arc::new(crate::mocks::RecordingCovers::new());

    let settings_store = crate::mocks::MockSettingsStore::default();
    let preferences = Preferences::hydrate(
        &playback,
        &Arc::new(Mutex::new(
            riff_backend::app::state::LibrarySession::default(),
        )),
        &settings_store,
        &ChannelTransport::new(unbounded().0),
    );

    let library_map: std::collections::HashMap<TrackId, Track> =
        tracks.iter().map(|t| (t.id.clone(), t.clone())).collect();
    let views = SessionViews::new(
        Box::new(crate::mocks::MockLibraryQueryStore {
            library: library_map,
            flat: tracks,
            library_counts: riff_persistence::store::LibraryCounts {
                tracks: PROBE_ROWS,
                artists: 1,
                albums: 1,
                genres: 1,
            },
            ..crate::mocks::MockLibraryQueryStore::default()
        }),
        Box::new(crate::mocks::MockPlaylistStore::default()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );

    let mutations = crate::mocks::MockLibraryMutationStore::new();
    let favorites_read = mutations.clone();
    let runtime = mock_runtime(MockRuntime {
        playback,
        library: Arc::new(Mutex::new(
            riff_backend::app::state::LibrarySession::default(),
        )),
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        settings: Box::new(settings_store),
        library_mutations: Box::new(mutations),
        session_views: views,
        tag_edits: Box::new(crate::mocks::FakeTagEdits::with_outcomes(vec![
            riff_backend::app::tag_edit_service::TagEditOutcome::Saved,
        ])),
        covers: Box::new(SharedCovers(covers_mock.clone())),
        ..Default::default()
    });
    let requests_handle = covers_mock.clone();

    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());
    let requested_line = signal(String::new());
    let requested_out = requested_line;
    let requests_read = requests_handle.clone();
    let serve_handle = requests_handle.clone();
    let prefetch_model = model;
    let prefetch_state = state;
    let favorite_line = signal(String::new());
    let favorite_out = favorite_line;

    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_shell::install(
            model,
            riff_gui::composition::surfaces(),
        ))
        .child(
            // The viewability report is the live handler's own trigger; the
            // probe's button drives the same window fn with a scripted pair,
            // so the headless test can assert the read discipline.
            button()
                .test_id("prefetch")
                .on_press(move || {
                    riff_gui_screens::library::list::prefetch(
                        prefetch_model,
                        &prefetch_state,
                        (0, 15),
                    );
                })
                .child(text("prefetch")),
        )
        .child(
            button()
                .test_id("serve")
                .on_press(move || {
                    for (id, _, size) in serve_handle.requested() {
                        serve_handle.serve_cover(
                            id,
                            size,
                            Some(DecodedCover {
                                rgba: [0x40u8, 0x80, 0xC0, 0xFF].repeat(56 * 56),
                                width: 56,
                                height: 56,
                            }),
                        );
                    }
                })
                .child(text("serve")),
        )
        .child(
            button()
                .test_id("read-requests")
                .on_press(move || {
                    let lines = requests_read
                        .requested()
                        .iter()
                        .filter_map(|(id, _, _)| {
                            id.0.rsplit('/')
                                .next()?
                                .trim_end_matches(".wav")
                                .parse::<usize>()
                                .ok()
                        })
                        .collect::<Vec<_>>();
                    requested_line.set(
                        lines
                            .iter()
                            .map(std::string::ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(","),
                    );
                })
                .child(text("read requests")),
        )
        .child(text(move || requested_out.get()).test_id("requests-count"))
        .child(
            button()
                .test_id("read-favorites")
                .on_press(move || {
                    let rows: Vec<String> = favorites_read
                        .favorites()
                        .into_iter()
                        .map(|(id, favorite)| format!("{} {favorite}", id.0))
                        .collect();
                    favorite_line.set(format!("favorites {}", rows.join(",")));
                })
                .child(text("read favorites")),
        )
        .child(text(move || favorite_out.get()).test_id("favorites"))
}

/// The chrome/transport probe: the list probe's runtime with a three-track
/// queue already loaded, the playing position mid-queue, and a readout of the
/// playback view the player bar renders from. A key's transport fact is read
/// as the session's own fact here rather than inferred from a glyph; the two
/// setup buttons move the seeded session to a state a shortcut's clamp edge
/// needs (the end of the track, no duration).
#[component]
pub(crate) fn ActionsProbeApp() -> impl IntoElement {
    let tracks: Vec<Track> = (0..PROBE_ROWS).map(probe_row).collect();
    let library_ids: Vec<TrackId> = tracks.iter().map(|t| t.id.clone()).collect();
    let mut queue = PlaybackQueue::new(library_ids[..3].to_vec());
    queue.current_index = Some(1);
    let playback = Arc::new(Mutex::new(PlaybackSession {
        queue,
        playback_state: PlaybackState::Playing,
        current_position: PlaybackPosition {
            current: Duration::from_secs(10),
            total: Some(Duration::from_secs(180)),
        },
        current_volume: 0.5,
        ..PlaybackSession::default()
    }));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), library_ids);

    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

    let settings_store = MockSettingsStore::default();
    let preferences = Preferences::hydrate(
        &playback,
        &Arc::new(Mutex::new(
            riff_backend::app::state::LibrarySession::default(),
        )),
        &settings_store,
        &ChannelTransport::new(unbounded().0),
    );

    let library_map: HashMap<TrackId, Track> =
        tracks.iter().map(|t| (t.id.clone(), t.clone())).collect();
    let views = SessionViews::new(
        Box::new(MockLibraryQueryStore {
            library: library_map,
            flat: tracks,
            library_counts: riff_persistence::store::LibraryCounts {
                tracks: PROBE_ROWS,
                artists: 1,
                albums: 1,
                genres: 1,
            },
            ..MockLibraryQueryStore::default()
        }),
        Box::new(MockPlaylistStore::default()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );

    let runtime = mock_runtime(MockRuntime {
        playback: Arc::clone(&playback),
        library: Arc::new(Mutex::new(
            riff_backend::app::state::LibrarySession::default(),
        )),
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        settings: Box::new(settings_store),
        session_views: views,
        tag_edits: Box::new(FakeTagEdits::new()),
        ..Default::default()
    });
    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());
    let at_end = Arc::clone(&playback);
    let no_duration = Arc::clone(&playback);

    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_shell::install(model, riff_gui::composition::surfaces()))
        // Probe controls are an absolute overlay, so the shell keeps the
        // full window height at the 800x600 floor rather than losing a band
        // below the player bar.
        .child(
            view()
                .absolute()
                .left(px(0.0))
                .bottom(px(0.0))
                .flex_col()
                .gap(px(8.0))
                .pointer_events(PointerEvents::BoxNone)
                .child(
                    text(move || {
                        let view = state.playback.get();
                        format!(
                            "playback state={:?} shuffle={} repeat={:?} muted={} volume={:.2} position={:.1} queue {} of {} current={}",
                            view.state,
                            view.shuffle,
                            view.repeat,
                            view.muted,
                            view.volume,
                            view.position_secs,
                            view.queue_index,
                            view.queue_len,
                            view.current
                                .as_ref()
                                .map_or("-", |track| track.id.0.as_str()),
                        )
                    })
                    .test_id("playback-view")
                    .pointer_events(PointerEvents::None),
                )
                .child(
                    view()
                        .flex_row()
                        .gap(px(8.0))
                        .pointer_events(PointerEvents::BoxNone)
                        .child(
                            button()
                                .test_id("set-position-end")
                                .on_press(move || {
                                    at_end.lock_or_recover().current_position.current =
                                        Duration::from_secs(178);
                                })
                                .child(text("end")),
                        )
                        .child(
                            button()
                                .test_id("clear-duration")
                                .on_press(move || {
                                    no_duration.lock_or_recover().current_position.total = None;
                                })
                                .child(text("no duration")),
                        )
                        .child(
                            button()
                                .test_id("update-idle")
                                .on_press(move || state.update_check.set(UpdateCheckState::Idle))
                                .child(text("update idle")),
                        )
                        .child(
                            button()
                                .test_id("update-up-to-date")
                                .on_press(move || {
                                    state.update_check.set(UpdateCheckState::UpToDate);
                                })
                                .child(text("update up to date")),
                        )
                        .child(
                            button()
                                .test_id("update-available")
                                .on_press(move || {
                                    state.update_check.set(UpdateCheckState::Available {
                                        version: "0.4.0".to_owned(),
                                    });
                                })
                                .child(text("update available")),
                        )
                        .child(
                            button()
                                .test_id("update-unavailable")
                                .on_press(move || {
                                    state.update_check.set(UpdateCheckState::Unavailable);
                                })
                                .child(text("update unavailable")),
                        ),
                ),
        )
}

/// The runtime the synthetic row probes mount: no seeded content — the rows
/// draw a caller's own display model — only the ports a row's bindings touch
/// (the favorite write's transport, the covers service, the tray).
fn row_probe_runtime() -> UiModel {
    row_probe_runtime_with(Arc::new(Mutex::new(
        riff_backend::app::state::LibrarySession::default(),
    )))
}

fn row_probe_runtime_with(
    library: Arc<Mutex<riff_backend::app::state::LibrarySession>>,
) -> UiModel {
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), Vec::new());

    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

    let views = SessionViews::new(
        Box::new(crate::mocks::MockLibraryQueryStore::default()),
        Box::new(crate::mocks::MockPlaylistStore::default()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );
    UiModel::new(
        mock_runtime(MockRuntime {
            playback,
            library,
            backend_events,
            ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
            session_views: views,
            tag_edits: Box::new(crate::mocks::FakeTagEdits::new()),
            ..Default::default()
        }),
        None,
    )
}

/// The missing-row probe: the row component over a synthetic display model
/// the store cannot serve — the flat All Tracks listing carries only
/// scanned-and-present rows, so the marker's proof is synthetic by
/// construction (recorded in the N6 trail).
#[component]
pub(crate) fn MissingRowProbeApp() -> impl IntoElement {
    let model = stored(row_probe_runtime());
    let state = model.with(|m| m.signals());
    let facts = || TrackRowView {
        offline: false,
        index: 0,
        id: TrackId("/music/gone.wav".to_owned()),
        title: "Ghost Track".to_owned(),
        artist: "Ghost Artist".to_owned(),
        album: "Ghost Album".to_owned(),
        track_number: None,
        duration: Some(Duration::from_secs(61)),
        favorite: true,
        file_path: "/music/gone.wav".to_owned(),
        format: "WAV".to_owned(),
        missing: true,
        flags: 0,
        finding_kind: None,
    };
    view().flex_1().flex_col().p(px(8.0)).child(row_of(
        model,
        state,
        RowMode::Library,
        facts,
        outside_traversal(),
        None,
    ))
}

/// The row-mode probe: the same display model drawn in each [`RowMode`], one
/// row per container so a test can count a row's cells. The seeded screens
/// prove the library and album contexts; no fixture carries a playlist whose
/// entries resolve, so the playlist row's shape is pinned here, against the
/// row's own contract rather than one screen's wiring.
#[component]
pub(crate) fn RowModesProbeApp() -> impl IntoElement {
    let model = stored(row_probe_runtime());
    let state = model.with(|m| m.signals());
    let facts = |index: usize| TrackRowView {
        offline: false,
        index,
        id: TrackId(format!("/music/row-{index}.wav")),
        title: "Probe Track".to_owned(),
        artist: "Probe Artist".to_owned(),
        album: "Probe Album".to_owned(),
        // The tag every row shares: an album's row paints it, a playlist's
        // paints its own place instead.
        track_number: Some(3),
        duration: Some(Duration::from_secs(61)),
        favorite: false,
        file_path: format!("/music/row-{index}.wav"),
        format: "WAV".to_owned(),
        missing: false,
        flags: 0,
        finding_kind: None,
    };
    let row = |mode: RowMode, index: usize| {
        let facts = facts(index);
        row_of(
            model,
            state,
            mode,
            move || facts.clone(),
            outside_traversal(),
            None,
        )
    };
    view()
        .flex_1()
        .flex_col()
        .p(px(8.0))
        .child(
            view()
                .test_id("row-library")
                .child(row(RowMode::Library, 0)),
        )
        .child(view().test_id("row-album").child(row(RowMode::Album, 0)))
        .child(
            view()
                .test_id("row-playlist")
                .child(row(RowMode::Playlist, 4)),
        )
        .child(
            view()
                .test_id("row-duplicate")
                .child(row(RowMode::Duplicate, 0)),
        )
}

/// The runtime the offline-row probe mounts: two Local Library Paths, one
/// with an observed volume (available) and one without (offline), so a row's
/// offline marker is resolved from the Library Session's cached availability.
fn offline_row_probe_model() -> Stored<UiModel> {
    let library = Arc::new(Mutex::new(
        riff_backend::app::state::LibrarySession::default(),
    ));
    {
        let mut session = library.lock_or_recover();
        let available =
            riff_backend::app::store::LibraryPathRecord::local(PathBuf::from("/mnt/available"));
        let unavailable =
            riff_backend::app::store::LibraryPathRecord::local(PathBuf::from("/mnt/offline"));
        session
            .library_paths
            .hydrate(&riff_backend::app::store::Settings {
                library_path_records: vec![available, unavailable],
                ..Default::default()
            });
        let snapshot = riff_backend::app::traits::VolumeSnapshot {
            volumes: vec![riff_backend::app::traits::ObservedVolume::new(
                PathBuf::from("/mnt/available"),
                riff_backend::app::traits::VolumeKind::Local,
                riff_backend::app::traits::VolumeIdentity::new(
                    riff_backend::app::traits::VolumeIdentitySource::LocalPath,
                    "/mnt/available",
                ),
                riff_persistence::path_identity::PathIdentityPolicy::DEFAULT,
            )],
        };
        let mut settings = MockSettingsStore::default();
        session
            .library_paths
            .apply_volume_snapshot(&snapshot, &mut settings);
    }
    stored(row_probe_runtime_with(library))
}

fn offline_probe_track(path: &str) -> Track {
    Track::fresh_scan(
        TrackId(path.to_owned()),
        PathBuf::from(path),
        riff_backend::domain::TrackMetadata {
            title: Some("Probe Track".to_owned()),
            artist: Some("Probe Artist".to_owned()),
            album: Some("Probe Album".to_owned()),
            album_artist: Some("Probe Artist".to_owned()),
            ..Default::default()
        },
        Some(Duration::from_secs(60)),
        Some(44_100),
        Some(2),
        None,
    )
}

/// The offline-row probe: one Track under the available Library Path and one
/// under the unavailable Library Path, both drawn through the shared row
/// anatomy so the Offline marker is the row's own state.
#[component]
pub(crate) fn OfflineRowProbeApp() -> impl IntoElement {
    let model = offline_row_probe_model();
    let state = model.with(|m| m.signals());
    let offline_facts = move || {
        let track = offline_probe_track("/mnt/offline/song.flac");
        track_row_of(model, &track, 0)
    };
    let available_facts = move || {
        let track = offline_probe_track("/mnt/available/song.flac");
        track_row_of(model, &track, 0)
    };
    view()
        .flex_1()
        .flex_col()
        .p(px(8.0))
        .child(view().test_id("offline-row").child(row_of(
            model,
            state,
            RowMode::Library,
            offline_facts,
            outside_traversal(),
            None,
        )))
        .child(view().test_id("available-row").child(row_of(
            model,
            state,
            RowMode::Library,
            available_facts,
            outside_traversal(),
            None,
        )))
}

fn offline_row_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<OfflineRowProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

#[test]
fn track_under_unavailable_library_path_shows_offline_before_playback() {
    let mut app = Headless::start(offline_row_desktop()).unwrap();
    app.wait_for("id:offline-row").unwrap();
    app.wait_for("id:offline-row >> id:track-offline").unwrap();
    assert_eq!(
        app.screen()
            .count("id:offline-row >> id:track-offline")
            .unwrap(),
        1,
        "the Track under the unavailable Library Path paints Offline"
    );
    assert_eq!(
        app.screen()
            .count("id:available-row >> id:track-offline")
            .unwrap(),
        0,
        "a Track under an available Library Path paints no Offline marker"
    );
    assert!(
        app.screen()
            .texts()
            .iter()
            .any(|text| text.contains("Offline")),
        "the Offline wording is visible"
    );
}

// --- The N6 tests -----------------------------------------------------------

fn list_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<ListProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    // The N6 row's columns need a desktop stage: the default headless
    // viewport is the phone (correction 13), which leaves no width beside
    // the left pane and the Properties pane.
    config.viewport = size(px(1280.0), px(800.0));
    config
}

fn missing_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<MissingRowProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

fn row_modes_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<RowModesProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

#[test]
fn the_stage_renders_the_virtual_track_list() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:Probe 000")
        .expect("the first row's pump-primed content");

    // The window is virtualized: some rows, never the whole store.
    let visible = app.screen().count("id:track-row").unwrap();
    assert!(
        visible > 0 && visible < PROBE_ROWS,
        "virtualized, got {visible}"
    );

    // The first row's content comes from the mock store.
    let title = app.screen().texts().join("\n");
    assert!(title.contains("Probe 000"), "the first row's title renders");
    assert!(title.contains("Probe Album"), "the album column renders");
}

#[test]
fn a_row_press_selects_and_properties_follows() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:Probe 000").expect("rows primed");
    assert_eq!(
        app.screen().count("id:inspector").unwrap(),
        0,
        "Properties starts folded"
    );

    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("text:Probe 000").unwrap();
    assert_eq!(
        app.screen().count("id:inspector").unwrap(),
        0,
        "a row press never opens a folded Properties pane"
    );

    open_properties(&mut app);
    app.wait_for("id:inspector >> text:Probe 000")
        .expect("the open pane shows the selection");

    app.press("id:track-row >> nth=1").unwrap();
    app.wait_for("id:inspector >> text:Probe 001")
        .expect("the readout followed the selection");

    // The band follows the selection: the pressed row paints it, the other
    // does not.
    let first = app.screen().view_style("id:track-row >> nth=0").unwrap();
    let second = app.screen().view_style("id:track-row >> nth=1").unwrap();
    assert!(
        second.is_some_and(|style| style.background_color.is_some()),
        "the selected row's band paints"
    );
    assert!(
        first.is_none_or(|style| style.background_color.is_none()),
        "the deselected row's band drops"
    );
}

/// Properties starts folded: a row press updates an open pane only, the
/// right-rail tab or Ctrl+I opens it, and the header's close folds it again
/// without losing the selection.
#[test]
fn properties_mounts_on_explicit_open_and_closes() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:Probe 000").expect("rows primed");

    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("text:Probe 000").unwrap();
    assert_eq!(
        app.screen().count("id:inspector").unwrap(),
        0,
        "Properties starts folded"
    );

    open_properties(&mut app);
    app.wait_for("id:inspector >> text:TRACK")
        .expect("the track readout names its kind");
    app.wait_for("id:inspector-close")
        .expect("the header carries the close");

    app.press("id:inspector-close").unwrap();
    app.wait_for_gone("id:inspector", Duration::from_secs(2))
        .expect("the close dismissed the column");
    let row = app.screen().view_style("id:track-row >> nth=0").unwrap();
    assert!(
        row.is_some_and(|style| style.background_color.is_some()),
        "the close is view state only: the row keeps its selection"
    );

    // A press on the row does not reopen a folded pane.
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("text:Probe 000").unwrap();
    assert_eq!(
        app.screen().count("id:inspector").unwrap(),
        0,
        "a row press never reopens a folded Properties pane"
    );

    app.press_key("ctrl+i").unwrap();
    app.wait_for("id:inspector >> text:TRACK")
        .expect("Ctrl+I opens the readout again");
}

#[test]
fn the_selection_survives_recycling() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:Probe 000").expect("rows primed");

    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("text:Probe 000").unwrap();

    // Away: far enough that every cell the selection was bound to is
    // recycled into other rows. Which deep row the clamped offset lands on
    // depends on the list's height (the sort header took 28px of it), so
    // the wait names the neighbourhood, not one index.
    for _ in 0..8 {
        app.scroll("id:track-list", px(1000.0)).unwrap();
    }
    app.wait_for("text:/^Probe 1[6-9]/").expect("scrolled deep");

    // Back: the same rows, re-bound by fresh cells.
    for _ in 0..8 {
        app.scroll("id:track-list", px(-1000.0)).unwrap();
    }
    app.wait_for("text:Probe 000").unwrap();
    let first = app.screen().view_style("id:track-row >> nth=0").unwrap();
    assert!(
        first.is_some_and(|style| style.background_color.is_some()),
        "the selection survived the recycle"
    );
    app.wait_for("text:Probe 000").unwrap();
}

#[test]
fn the_prefetch_window_requests_ascending_in_a_bounded_window() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:Probe 000").expect("rows primed");

    // Drive the window the way the viewability handler does, with the
    // probe's scripted pair, then read the request log's row order.
    app.press("id:prefetch").unwrap();
    app.press("id:read-requests").unwrap();
    app.wait_for("text:/^0,/")
        .expect("the window asked for the viewable rows first");

    let text = app.screen().texts().join("\n");
    let line = text
        .lines()
        .find(|line| line.contains(','))
        .expect("the request-order readout");
    let indices: Vec<usize> = line
        .split(',')
        .filter_map(|n| n.trim().parse().ok())
        .collect();
    assert!(!indices.is_empty(), "the window requested covers");
    let sorted = indices
        .iter()
        .try_fold(0usize, |last, &next| (last <= next).then_some(next))
        .is_some();
    assert!(sorted, "requests ascend: {indices:?}");

    // The window is the bound: one report's widened range, never the store.
    let bound = PREFETCH_LOOKAHEAD + PREFETCH_LOOKBACK + 80;
    assert!(
        indices.len() <= bound,
        "the window stayed bounded: {} <= {bound}",
        indices.len()
    );
    // Ahead of the viewport: the lookahead's reach, not just the visible 28.
    assert!(
        indices.len() > 28,
        "the window prefetched ahead: {} requests",
        indices.len()
    );
}

#[test]
fn cover_arrivals_swap_the_placeholder_for_the_image() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:Probe 000").expect("rows primed");

    // The rows open on the placeholder (nothing asked yet).
    let placeholders = app.screen().count("id:cover-placeholder").unwrap();
    assert!(placeholders > 0, "the tiles open on the placeholder");

    // Ask (the viewability handler's window), serve the answers, and the
    // pump's drain files them: the tiles' branch flips to the arrivals.
    // Headless proves the STRUCTURE of the RGBA path — not painted pixels
    // (correction 13: the pixels are the windowed screenshot's proof).
    app.press("id:prefetch").unwrap();
    app.press("id:serve").unwrap();
    app.wait_for_gone("id:cover-placeholder", Duration::from_secs(4))
        .expect("every tile shows its arrival");
}

#[test]
fn the_playing_marker_paints_on_the_current_row() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:Probe 000").expect("rows primed");
    app.wait_for("label:Shuffle play").unwrap();

    // The applier's PlayRandom loads the store's first row: row 0 becomes
    // the current track and its row paints the marker.
    app.press("id:transport-play").unwrap();
    app.wait_for("label:Pause").unwrap();
    app.wait_for("id:row-playing")
        .expect("the current row carries the marker");
}

#[test]
fn the_missing_marker_renders_on_a_synthetic_row() {
    let mut app = Headless::start(missing_desktop()).unwrap();
    app.wait_for("id:row-missing").expect("the marker paints");
    let texts = app.screen().texts().join("\n");
    assert!(texts.contains("(missing)"), "the marker's word renders");
    assert!(
        texts.contains("Ghost Track"),
        "the row's other columns render"
    );
}

/// One row anatomy, three column sets. The library listing leads with the
/// art and names all three facts; an album's listing stands beside its own
/// name and art, so its rows lead with the file's number and repeat neither
/// name; a playlist numbers its rows by place and names the artist, with no
/// album column. The two numbered rows carry the same tag, so the numbers
/// they paint prove which rule filled the cell.
#[test]
fn a_row_draws_the_columns_its_context_names() {
    fn count(app: &Headless, selector: &str) -> usize {
        app.screen().count(selector).unwrap()
    }
    let mut app = Headless::start(row_modes_desktop()).unwrap();
    app.wait_for("id:track-row").expect("the three rows");

    assert_eq!(
        count(&app, "id:row-library >> id:row-cover"),
        1,
        "library art"
    );
    assert_eq!(
        count(&app, "id:row-library >> id:row-number"),
        0,
        "no sequence"
    );
    assert_eq!(count(&app, "id:row-library >> id:row-artist"), 1);
    assert_eq!(count(&app, "id:row-library >> id:row-album"), 1);

    assert_eq!(
        count(&app, "id:row-album >> id:row-cover"),
        0,
        "no repeated art"
    );
    assert_eq!(count(&app, "id:row-album >> id:row-number"), 1);
    assert_eq!(
        count(&app, "id:row-album >> id:row-artist"),
        0,
        "no repeats"
    );
    assert_eq!(count(&app, "id:row-album >> id:row-album"), 0, "no repeats");
    app.wait_for("id:row-album >> text:3")
        .expect("the file's own number");

    assert_eq!(
        count(&app, "id:row-playlist >> id:row-cover"),
        1,
        "playlist art"
    );
    assert_eq!(count(&app, "id:row-playlist >> id:row-number"), 1);
    assert_eq!(count(&app, "id:row-playlist >> id:row-artist"), 1);
    assert_eq!(
        count(&app, "id:row-playlist >> id:row-album"),
        0,
        "no album"
    );
    app.wait_for("id:row-playlist >> text:5")
        .expect("the place in the list, not the tag");

    // A Duplicate Tracks row tells copies apart by file path and format,
    // not by the artist and album the group already names.
    assert_eq!(count(&app, "id:row-duplicate >> id:row-cover"), 0);
    assert_eq!(count(&app, "id:row-duplicate >> id:row-number"), 0);
    assert_eq!(count(&app, "id:row-duplicate >> id:row-artist"), 0);
    assert_eq!(count(&app, "id:row-duplicate >> id:row-album"), 0);
    assert_eq!(count(&app, "id:row-duplicate >> id:row-path"), 1);
    assert_eq!(count(&app, "id:row-duplicate >> id:row-format"), 1);
    app.wait_for("id:row-duplicate >> text:/row-0\\.wav/")
        .expect("the copy's file path");
    app.wait_for("id:row-duplicate >> text:WAV")
        .expect("the copy's format");
}

/// The favorite column is a press target, not the 16 px glyph alone: the
/// cell spans the heart's 24 px column and the row's whole content height,
/// so a press anywhere in that box toggles the flag. The 44 px row reserves
/// one hairline top and bottom for its focus ring, which leaves the cell
/// 42 px tall — still well past the 24 px target floor.
#[test]
fn the_row_library_favorite_cell_is_a_full_press_target() {
    use riff_gui_theme::tokens;

    let mut app = Headless::start(row_modes_desktop()).unwrap();
    app.wait_for("id:row-library >> id:row-favorite")
        .expect("the library row's heart");

    let id = app
        .screen()
        .id("id:row-library >> id:row-favorite")
        .unwrap();
    let (width, height) = size_of(bounds_of(&app, id));
    assert!(
        width >= tokens::FAVORITE_COL_W,
        "the favorite cell is {width} px wide, short of its {} px column",
        tokens::FAVORITE_COL_W
    );
    let content_height = tokens::ROW_H - 2.0 * tokens::BORDER_HAIRLINE;
    assert!(
        height >= content_height,
        "the favorite cell is {height} px tall, short of the row's {content_height} px content"
    );
}

/// A truncated row cell glosses its full value: the title cell raises its
/// tooltip while the pointer rests on it, carrying the same text the cell
/// draws, so a name the column cuts stays readable (F4).
#[test]
fn the_row_title_raises_its_full_value_tooltip() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    app.wait_for("text:Probe 000").expect("rows primed");

    app.hover("id:track-row >> nth=0 >> id:row-title").unwrap();
    app.wait_for("id:row-title-tooltip >> text:Probe 000")
        .expect("the title cell's tooltip carries its full value");
}

#[test]
fn the_traversal_reaches_the_list_and_enter_selects() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:Probe 000").expect("rows primed");
    assert_eq!(
        app.screen().count("id:inspector").unwrap(),
        0,
        "Properties is a selection's, not the window's"
    );
    open_properties(&mut app);

    // Through the chrome ring (13), the left rail's first tab, Right into
    // the pane's first row and Right into the flat stage's first column; the
    // step reveals the focused row and Enter selects it — asserted by the
    // selection's own facts, not by row 0's text (which the mount already
    // shows): the readout mounts, and the focused row's band paints.
    for _ in 0..(11 + 1) {
        app.press_key("down").unwrap();
    }
    app.press_key("right").unwrap();
    app.press_key("right").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("id:inspector")
        .expect("Enter selected the focused row");
    let first = app.screen().view_style("id:track-row >> nth=0").unwrap();
    assert!(
        first.is_some_and(|style| style.background_color.is_some()),
        "the focused row's band paints"
    );
}

// --- The N6 perf drive (ignored by default) ---------------------------------

/// The P0 scroll-budget drive, replayed against the nsh frontend's list:
/// headless over the REAL 50k fixture store (`RIFF_N3_STORE`, the .scratch
/// fixture — never the live store), jump deep, then 20 scroll steps of
/// 2000 pt timed. The P0 spike's direct per-row pattern measured ~3086
/// ms/step on this machine; the prefetch window is what must hold the
/// budget now. Run: `cargo test -p riff-tests n6_scroll_drive -- --ignored
/// --nocapture`.
/// The drive probe: the REAL runtime over the fixture store (the app's own
/// store path resolution), under the real shell — the production path
/// without the debug readout in front of it.
#[component]
pub(crate) fn DriveApp() -> impl IntoElement {
    riff_gui_theme::fonts::register_sans_fonts();
    let store_path = riff_gui::store_path().expect("store path resolves");
    let (rt, lifecycle) = riff_backend::composition::AppRuntime::spawn(&store_path)
        .expect("the fixture store spawns");
    let model = stored(UiModel::new(rt, Some(lifecycle)));
    riff_gui_bridge::install(model);
    riff_gui_shell::install(model, riff_gui::composition::surfaces())
}

#[test]
#[ignore = "needs the synthetic 50k fixture store at RIFF_N3_STORE"]
fn n6_scroll_drive_over_the_fixture_store() {
    if std::env::var_os("RIFF_N3_STORE").is_none() {
        panic!("set RIFF_N3_STORE to the synthetic fixture store");
    }
    let mut config = EngineConfig::new(crate::windowed_root::<DriveApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("label:All Tracks")
        .expect("the library primed");

    // Jump deep, settle, then time the steps.
    app.press_key("mod+alt+j").unwrap();
    std::thread::sleep(Duration::from_millis(1500));

    let steps = 20;
    let t0 = std::time::Instant::now();
    for _ in 0..steps {
        app.scroll("id:track-list", px(2000.0)).unwrap();
    }
    let total = t0.elapsed();
    println!(
        "N6 DRIVE: {steps} steps of 2000pt over 50k rows: total {} ms, per-step {:.0} ms (P0 upper bound ~3086 ms/step)",
        total.as_millis(),
        total.as_secs_f64() * 1000.0 / f64::from(steps),
    );
}

/// The read-cost probe behind the drive number: pure `track_row` timings at
/// depth, no UI — what part of a scroll step is the seam's reads.
#[test]
#[ignore = "needs the synthetic 50k fixture store at RIFF_N3_STORE"]
fn n6_read_cost_probe() {
    use riff_backend::app::state::TrackSort;
    if std::env::var_os("RIFF_N3_STORE").is_none() {
        panic!("set RIFF_N3_STORE to the synthetic fixture store");
    }
    let store_path = riff_gui::store_path().expect("store path resolves");
    let (mut rt, _lifecycle) =
        riff_backend::composition::AppRuntime::spawn(&store_path).expect("fixture store");
    let reads_at = |rt: &mut riff_backend::composition::AppRuntime,
                    start: usize,
                    count: usize|
     -> std::time::Duration {
        let t0 = std::time::Instant::now();
        for i in 0..count {
            let _ = rt
                .session_views
                .track_row("", TrackSort::NumberAsc, start + i);
        }
        t0.elapsed()
    };
    let _ = rt.session_views.track_count("", TrackSort::NumberAsc);
    let cold = reads_at(&mut rt, 40000, 50);
    let warm = reads_at(&mut rt, 40000, 50);
    let next_window = reads_at(&mut rt, 40050, 50);
    let walk = reads_at(&mut rt, 40100, 100);
    println!(
        "N6 READS: depth-40000 cold(50) {cold:?} warm(50) {warm:?} next-window(50) {next_window:?} walk(100) {walk:?}"
    );
}

// --- The N7 browse probes -----------------------------------------------------

use riff_backend::app::state::{BrowserSelection, LibrarySession};
use riff_backend::domain::{Album, Artist, GenreCount};
use riff_gui_screens::library::search;

/// The browse probe's store: three artists, four albums, six tracks, two
/// genres, and a synthetic folder tree — names the tests assert on, in the
/// order the mock serves them.
const ARTIST_A: &str = "Paper Lanterns";
const ARTIST_B: &str = "Amber Signals";
const ARTIST_C: &str = "Quiet Foxes";
const ALBUM_A1: &str = "Neon Tide";
const ALBUM_A2: &str = "Paper Hearts";
const ALBUM_B1: &str = "Golden Fields";
const ALBUM_C1: &str = "Harbor Lights";
const GENRE_ONE: &str = "Ambient";

/// The needle the browse probe's store matches nothing against: its
/// `matching_searches` lists only `"neon"`, so this one empties the listing.
const NO_MATCH_NEEDLE: &str = "zzz";

fn browse_track(path: &str, title: &str, artist: &str, album: &str) -> Track {
    crate::test_utils::create_test_track_with_metadata(path, path, artist, title, album)
}

/// The album's track rows, in canonical order, numbered as a real album's
/// files are — the album listing's sequence column reads the files' own
/// numbers.
fn browse_album_tracks(artist: &str, album: &str, titles: &[&str]) -> Vec<Track> {
    titles
        .iter()
        .enumerate()
        .map(|(at, title)| {
            let mut track = browse_track(
                &format!(
                    "/music/{}/{}.wav",
                    album.to_lowercase().replace(' ', "-"),
                    at
                ),
                title,
                artist,
                album,
            );
            track.metadata.track_number = u32::try_from(at + 1).ok();
            track
        })
        .collect()
}

/// The probe's whole seed, built once and sliced into the mock's fields.
struct BrowseSeed {
    tracks: Vec<Track>,
    albums: Vec<(String, String, Vec<Track>)>,
    artists: Vec<(String, Vec<String>)>,
}

fn browse_seed() -> BrowseSeed {
    let albums: Vec<(String, String, Vec<Track>)> = vec![
        (
            ARTIST_A.to_owned(),
            ALBUM_A1.to_owned(),
            browse_album_tracks(ARTIST_A, ALBUM_A1, &["Neon One", "Neon Two"]),
        ),
        (
            ARTIST_A.to_owned(),
            ALBUM_A2.to_owned(),
            browse_album_tracks(ARTIST_A, ALBUM_A2, &["Paper Heart"]),
        ),
        (
            ARTIST_B.to_owned(),
            ALBUM_B1.to_owned(),
            browse_album_tracks(ARTIST_B, ALBUM_B1, &["Golden One", "Golden Two"]),
        ),
        (
            ARTIST_C.to_owned(),
            ALBUM_C1.to_owned(),
            browse_album_tracks(ARTIST_C, ALBUM_C1, &["Harbor One"]),
        ),
    ];
    let artists: Vec<(String, Vec<String>)> = vec![
        (
            ARTIST_A.to_owned(),
            vec![ALBUM_A1.to_owned(), ALBUM_A2.to_owned()],
        ),
        (ARTIST_B.to_owned(), vec![ALBUM_B1.to_owned()]),
        (ARTIST_C.to_owned(), vec![ALBUM_C1.to_owned()]),
    ];
    let tracks: Vec<Track> = albums
        .iter()
        .flat_map(|(_, _, rows)| rows.clone())
        .collect();
    BrowseSeed {
        tracks,
        albums,
        artists,
    }
}

/// The browse probe: the mock runtime over the seeded store under the real
/// shell, plus the three query triggers (the titlebar field's own write, a
/// needle nothing matches, and its Escape flow, driven by buttons because a
/// headless engine has no text-input surface) and the readouts the
/// assertions read.
#[component]
pub(crate) fn BrowseProbeApp() -> impl IntoElement {
    let seed = browse_seed();
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let library_ids: Vec<TrackId> = seed.tracks.iter().map(|t| t.id.clone()).collect();
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), library_ids);

    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

    let mut settings_store = crate::mocks::MockSettingsStore::default();
    let library = Arc::new(Mutex::new(LibrarySession::default()));

    // The synthetic folder tree: the registered root the session carries,
    // and the children and direct tracks the mock serves per directory. The
    // registration persists into the mock Settings so `Preferences::hydrate`
    // below restores it rather than clearing the record set.
    let folder_root = std::path::PathBuf::from("/music-lib");
    let folder_artist_a = folder_root.join(ARTIST_A);
    let folder_artist_b = folder_root.join(ARTIST_B);
    let folder_album_a1 = folder_artist_a.join(ALBUM_A1);
    let folder_album_b1 = folder_artist_b.join(ALBUM_B1);
    library
        .lock_or_recover()
        .library_paths
        .register(folder_root.clone(), &mut settings_store);

    let album_rows_for = |artist: &str, album: &str| -> Vec<Track> {
        seed.albums
            .iter()
            .find(|(a, t, _)| a == artist && t == album)
            .map(|(_, _, rows)| rows.clone())
            .unwrap_or_default()
    };
    let albums_of = |artist: &str| -> Vec<Album> {
        seed.albums
            .iter()
            .filter(|(a, _, _)| a == artist)
            .map(|(_, title, rows)| Album {
                title: title.clone(),
                artist: artist.to_owned(),
                tracks: rows.iter().map(|t| t.id.clone()).collect(),
                year: Some(2024),
                genre: None,
            })
            .collect()
    };

    let albums_by_artist: std::collections::HashMap<String, Vec<Album>> = seed
        .artists
        .iter()
        .map(|(name, _)| (name.clone(), albums_of(name)))
        .collect();
    let tracks_by_album: std::collections::HashMap<(String, String), Vec<Track>> = seed
        .albums
        .iter()
        .map(|(artist, title, rows)| {
            (
                (artist.clone(), title.clone()),
                album_rows_for(artist, title),
            )
        })
        .collect();

    // The flat listing grows past the viewport (filler rows behind the six
    // real ones), so the scroll-restore proof has room to scroll in.
    let fillers: Vec<Track> = (0..100)
        .map(|at| {
            browse_track(
                &format!("/music/filler/{at:03}.wav"),
                &format!("Filler {at:03}"),
                "Filler Artist",
                "Filler Album",
            )
        })
        .collect();
    let flat_rows: Vec<Track> = seed
        .tracks
        .iter()
        .cloned()
        .chain(fillers.iter().cloned())
        .collect();

    // The album folder's direct tracks run past the tree's viewport, so the
    // reveal proof has somewhere to scroll. The flat listing does not see
    // these rows: they exist only as files directly inside the folder.
    let folder_album_rows = {
        let mut rows = album_rows_for(ARTIST_A, ALBUM_A1);
        rows.extend((0..60).map(|at| {
            browse_track(
                &format!("/music/reveal/{at:02}.wav"),
                &format!("Reveal {at:02}"),
                ARTIST_A,
                ALBUM_A1,
            )
        }));
        rows
    };
    // The artists root runs past the viewport (the reveal proof steps the
    // cursor deep), with the seeded three first so every walk's row indices
    // stay put. The fillers carry no albums: only the root lists them.
    let artists: Vec<Artist> = seed
        .artists
        .iter()
        .map(|(name, albums)| Artist {
            name: name.clone(),
            albums: albums.clone(),
        })
        .chain((0..40).map(|at| Artist {
            name: format!("Reveal Artist {at:02}"),
            albums: Vec::new(),
        }))
        .collect();

    let views = SessionViews::new(
        Box::new(crate::mocks::MockLibraryQueryStore {
            library: flat_rows
                .iter()
                .map(|t| (t.id.clone(), t.clone()))
                .collect(),
            flat: flat_rows,
            // The search listing answers only the seeded needle: the two
            // Neon Tide rows.
            search: album_rows_for(ARTIST_A, ALBUM_A1),
            matching_searches: vec!["neon".to_owned()],
            artists,
            albums: albums_of(ARTIST_A),
            paged_albums: seed
                .albums
                .iter()
                .map(|(artist, title, rows)| Album {
                    title: title.clone(),
                    artist: artist.clone(),
                    tracks: rows.iter().map(|t| t.id.clone()).collect(),
                    year: Some(2024),
                    genre: None,
                })
                .collect(),
            albums_by_artist,
            tracks_by_album,
            genre_counts: vec![
                GenreCount {
                    genre: GENRE_ONE.to_owned(),
                    tracks: 4,
                },
                GenreCount {
                    genre: "Jazz".to_owned(),
                    tracks: 2,
                },
            ],
            genre_artists: vec![
                Artist {
                    name: ARTIST_A.to_owned(),
                    albums: vec![ALBUM_A1.to_owned()],
                },
                Artist {
                    name: ARTIST_B.to_owned(),
                    albums: vec![ALBUM_B1.to_owned()],
                },
            ],
            genre_albums: albums_of(ARTIST_A),
            genre_album_tracks: album_rows_for(ARTIST_A, ALBUM_A1),
            hit_artists: vec![Artist {
                name: ARTIST_A.to_owned(),
                albums: vec![ALBUM_A1.to_owned()],
            }],
            // The needle's genre-scoped hits: one genre (two hit tracks), one
            // artist, one album — the non-hit genre, artist and album filter
            // away under it.
            hit_genre_counts: vec![GenreCount {
                genre: GENRE_ONE.to_owned(),
                tracks: 2,
            }],
            hit_artists_in_genre: vec![Artist {
                name: ARTIST_A.to_owned(),
                albums: vec![ALBUM_A1.to_owned()],
            }],
            hit_albums_in_genre: vec![albums_of(ARTIST_A).remove(0)],
            folder_tree_ids: seed.tracks.iter().map(|track| track.id.clone()).collect(),
            folder_children_by_dir: [
                (
                    folder_root.clone(),
                    vec![folder_artist_a.clone(), folder_artist_b.clone()],
                ),
                (folder_artist_a.clone(), vec![folder_album_a1.clone()]),
                (folder_artist_b.clone(), vec![folder_album_b1.clone()]),
            ]
            .into_iter()
            .collect(),
            tracks_by_dir: [(folder_album_a1.clone(), folder_album_rows)]
                .into_iter()
                .collect(),
            // The probe's folders match no needle: the folders stage's
            // cursor-hygiene query prunes the tree. The listing suites never
            // mount the tree, so their "neon" filtering is unaffected.
            folder_search_match: false,
            library_counts: riff_persistence::store::LibraryCounts {
                tracks: seed.tracks.len(),
                artists: seed.artists.len(),
                albums: seed.albums.len(),
                genres: 2,
            },
            ..crate::mocks::MockLibraryQueryStore::default()
        }),
        Box::new(crate::mocks::MockPlaylistStore::default()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );

    let preferences = Preferences::hydrate(
        &playback,
        &library,
        &settings_store,
        &ChannelTransport::new(unbounded().0),
    );

    let covers_mock = std::sync::Arc::new(crate::mocks::RecordingCovers::new());
    let runtime = mock_runtime(MockRuntime {
        playback,
        library,
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        settings: Box::new(settings_store),
        session_views: views,
        tag_edits: Box::new(crate::mocks::FakeTagEdits::new()),
        covers: Box::new(SharedCovers(Arc::clone(&covers_mock))),
        ..Default::default()
    });

    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());
    let folder_paths = [
        folder_root.clone(),
        folder_artist_a.clone(),
        folder_artist_b.clone(),
        folder_album_a1.clone(),
        folder_album_b1.clone(),
    ];
    let folder_requests_read = Arc::clone(&covers_mock);
    let folder_requests_serve = Arc::clone(&covers_mock);
    let folder_requests_line = signal(String::new());
    let folder_requests_out = folder_requests_line;
    let session = signal(String::new());
    let session_line = session;
    let model_for_query = model;
    let model_for_no_match = model;
    let model_for_escape = model;
    let model_for_read = model;
    let escape_ref = element_ref();
    let search_line = state.search;
    let nav_line = state.nav;

    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_shell::install(
            model,
            riff_gui::composition::surfaces(),
        ))
        .child(text(move || format!("nav {:?}", nav_line.get())).test_id("nav-view"))
        .child(text(move || session_line.get()).test_id("session-view"))
        .child(text(move || format!("needle {}", search_line.get())).test_id("needle-view"))
        .child(
            button()
                .test_id("read-session")
                .on_press(move || {
                    let nav = model_for_read.with(|m| m.signals()).nav.get();
                    let walk: Vec<String> = nav
                        .browser_path
                        .iter()
                        .map(|selection| match selection {
                            BrowserSelection::Artist(name) => format!("artist {name}"),
                            BrowserSelection::Album { artist, title } => {
                                format!("album {artist} / {title}")
                            }
                            BrowserSelection::Genre(genre) => format!("genre {genre}"),
                        })
                        .collect();
                    session.set(format!("path {}", walk.join(" > ")));
                })
                .child(text("read session")),
        )
        .child(
            view()
                .flex_row()
                .gap_2()
                .child(
                    button()
                        .test_id("set-query")
                        .on_press(move || search::query_input(model_for_query, "neon"))
                        .child(text("set query")),
                )
                .child(
                    // The needle the store matches nothing against: the
                    // filtered listing's empty block.
                    button()
                        .test_id("set-nomatch-query")
                        .on_press(move || search::query_input(model_for_no_match, NO_MATCH_NEEDLE))
                        .child(text("set no-match query")),
                )
                .child(
                    button()
                        .test_id("escape-query")
                        .on_press(move || {
                            search::escape(model_for_escape, escape_ref);
                        })
                        .child(text("escape")),
                ),
        )
        .child(
            button()
                .test_id("read-folder-requests")
                .on_press(move || {
                    let mut names: Vec<String> = folder_requests_read
                        .requested()
                        .into_iter()
                        .filter(|(_, path, _)| folder_paths.contains(path))
                        .filter_map(|(_, path, _)| {
                            path.file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                        })
                        .collect();
                    names.sort();
                    names.dedup();
                    folder_requests_line.set(format!("folders {}", names.join(",")));
                })
                .child(text("read folder requests")),
        )
        .child(
            button()
                .test_id("serve-folder-covers")
                .on_press(move || {
                    for (id, _, size) in folder_requests_serve.requested() {
                        let (width, height) = (size.width, size.height);
                        let pixels = usize::try_from(width * height).unwrap_or(0) * 4;
                        folder_requests_serve.serve_cover(
                            id,
                            size,
                            Some(DecodedCover {
                                rgba: [0x40u8, 0x80, 0xC0, 0xFF].repeat(pixels / 4),
                                width,
                                height,
                            }),
                        );
                    }
                })
                .child(text("serve folder covers")),
        )
        .child(text(move || folder_requests_out.get()).test_id("folder-requests"))
}

fn browse_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<BrowseProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

fn start_browse() -> Headless {
    let mut app = Headless::start(browse_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app
}

/// The Artists walk: the root and the artist's albums stay side by side as
/// the album's Tracks column joins them; the session's drill-down path
/// carries every selection.
#[test]
fn the_artists_walk_lands_on_albums_then_tracks() {
    let mut app = start_browse();
    app.press("id:nav-artists").unwrap();
    app.wait_for("id:column-artists >> label:Paper Lanterns")
        .expect("the artists root");
    app.wait_for("id:column-artists >> label:Quiet Foxes")
        .expect("every artist");
    open_properties(&mut app);

    app.press("id:column-artists >> id:entity-row >> nth=1")
        .unwrap();
    app.wait_for("id:column-artist-albums >> label:Golden Fields")
        .expect("the artist's albums");
    app.wait_for("id:column-artists >> label:Quiet Foxes")
        .expect("the parent column stays mounted");
    app.wait_for("id:inspector >> text:Amber Signals")
        .expect("the artist's readout is the deepest selection");
    app.wait_for("id:inspector >> text:1 album")
        .expect("the artist's album count");

    app.press("id:column-artist-albums >> id:entity-row >> nth=0")
        .unwrap();
    app.wait_for("id:column-tracks >> text:Golden One")
        .expect("the album's tracks");
    app.wait_for("id:column-tracks >> text:Golden Two")
        .expect("both rows in canonical order");
    app.wait_for("id:column-artists >> label:Paper Lanterns")
        .expect("the root column stays beside the tracks");

    app.press("id:read-session").unwrap();
    app.wait_for("text:path artist Amber Signals > album Amber Signals / Golden Fields")
        .expect("the session's drill-down path holds both selections");
}

/// The Albums root walks straight to its tracks, with the root column still
/// beside them.
#[test]
fn the_albums_root_walks_to_its_tracks() {
    let mut app = start_browse();
    app.press("id:nav-albums").unwrap();
    app.wait_for("id:column-albums >> label:Neon Tide")
        .expect("the albums root");
    app.wait_for("id:column-albums >> label:Paper Hearts")
        .expect("every album");

    app.press("id:column-albums >> id:entity-row >> nth=0")
        .unwrap();
    app.wait_for("id:column-tracks >> text:Neon One")
        .expect("the album's tracks");
    app.wait_for("id:column-tracks >> text:Neon Two")
        .expect("both rows");
}

/// One row anatomy, the columns its listing can fill. The album's track
/// column stands beside the album's name and art, so its rows carry the
/// files' own numbers where the library listing carries the cover, and drop
/// the artist and album columns that would repeat the column to their left.
/// The library listing — the whole collection — keeps the art and all three
/// names, and has no sequence of its own to number.
#[test]
fn the_album_track_row_draws_the_sequence_not_the_names() {
    let mut app = start_browse();
    app.press("id:nav-albums").unwrap();
    app.wait_for("id:column-albums >> label:Neon Tide")
        .expect("the albums root");

    app.press("id:column-albums >> id:entity-row >> nth=0")
        .unwrap();
    app.wait_for("id:column-tracks >> text:Neon One")
        .expect("the album's tracks");

    app.wait_for("id:column-tracks >> text:1")
        .expect("the first track's own number");
    app.wait_for("id:column-tracks >> text:2")
        .expect("the second track's own number");
    assert_eq!(
        app.screen()
            .count("id:column-tracks >> id:row-cover")
            .unwrap(),
        0,
        "the album's art is not repeated on every row"
    );
    assert_eq!(
        app.screen()
            .count("id:column-tracks >> id:row-artist")
            .unwrap(),
        0,
        "the artist column would repeat the column beside it"
    );
    assert_eq!(
        app.screen()
            .count("id:column-tracks >> id:row-album")
            .unwrap(),
        0,
        "the album column would repeat the column beside it"
    );

    app.press("id:nav-all-tracks").unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:Neon One").expect("the flat listing");
    assert_eq!(
        app.screen()
            .count("id:track-list >> id:row-number")
            .unwrap(),
        0,
        "the library listing has no sequence of its own"
    );
    assert!(
        app.screen()
            .count("id:track-list >> id:row-artist")
            .unwrap()
            > 0,
        "the flat listing still names each row's artist"
    );
    assert!(
        app.screen().count("id:track-list >> id:row-cover").unwrap() > 0,
        "the flat listing still shows each row's art"
    );
}

/// Selecting an album opens that album in the stage's rightmost column. The
/// Properties pane resolves the live selection, the selected track first and the
/// deepest entity of the drill-down path (`album > artist > genre`) next, so
/// an album row press reads the album's title, artist-year line, aggregated
/// tag section and details, and a track press takes the panel back to the
/// track.
#[test]
fn selecting_an_album_opens_its_readout_in_properties() {
    let mut app = start_browse();
    app.press("id:nav-albums").unwrap();
    app.wait_for("id:column-albums >> label:Neon Tide")
        .expect("the albums root");
    open_properties(&mut app);

    app.press("id:column-albums >> id:entity-row >> nth=0")
        .unwrap();
    app.wait_for("id:column-tracks >> text:Neon One")
        .expect("the album's tracks open");

    app.wait_for("id:inspector >> text:Neon Tide")
        .expect("the readout shows the selected album");
    app.wait_for("id:inspector >> text:Paper Lanterns \u{b7} 2024")
        .expect("the album's artist and year line");
    app.wait_for("id:inspector >> text:Mixed across 2 tracks")
        .expect("the two tracks' titles aggregate to a mixed row");
    app.wait_for("id:inspector >> text:2")
        .expect("the album's track count");
    app.wait_for("id:inspector >> text:ALBUM")
        .expect("the header names the readout's kind");
    app.wait_for("id:tag-edit-open")
        .expect("the album readout offers the tag editor");

    // The mixed row is the only gloss: its tooltip names the titles the two
    // tracks carry, and it waits for the pointer like every hint.
    app.wait_for_gone("id:inspector-tag-detail", Duration::from_millis(500))
        .expect("the gloss waits for the pointer");
    app.hover("id:inspector-tag >> nth=0").unwrap();
    app.wait_for("id:inspector-tag-detail >> text:Neon One \u{b7} Neon Two")
        .expect("the mixed title row's tooltip names both titles");

    app.press("id:column-tracks >> id:track-row >> nth=1")
        .unwrap();
    app.wait_for("id:inspector >> text:Neon Two")
        .expect("the track readout");
}

/// The Genres walk: genre, its artists, an artist's genre albums, and the
/// album's genre-scoped tracks, four columns deep.
#[test]
fn the_genres_walk_reaches_the_tracks() {
    let mut app = start_browse();
    app.press("id:nav-genres").unwrap();
    app.wait_for("id:column-genres >> label:Ambient")
        .expect("the genres root");
    app.wait_for("id:column-genres >> text:4 tracks")
        .expect("the genre's count line");
    open_properties(&mut app);

    app.press("id:column-genres >> id:entity-row >> nth=0")
        .unwrap();
    app.wait_for("id:column-genre-artists >> label:Paper Lanterns")
        .expect("the genre's artists");
    app.wait_for("id:inspector >> text:4 tracks")
        .expect("the genre's readout is the deepest selection");

    app.press("id:column-genre-artists >> id:entity-row >> nth=0")
        .unwrap();
    app.wait_for("id:column-genre-artist-albums >> label:Neon Tide")
        .expect("the artist's albums in the genre");

    app.press("id:column-genre-artist-albums >> id:entity-row >> nth=0")
        .unwrap();
    app.wait_for("id:column-tracks >> label:/^Neon One/")
        .expect("the genre-scoped tracks");
    app.wait_for("id:column-genres >> label:Ambient")
        .expect("the root column stays at the left edge");
}

/// Steps the traversal from nothing into the active stage's last non-empty
/// column: the eleven chrome slots, the left rail's first tab, Right into
/// the pane's first row, then Right into the stage.
fn focus_browse_stage(app: &mut Headless) {
    for _ in 0..(11 + 1) {
        app.press_key("down").unwrap();
    }
    app.press_key("right").unwrap();
    app.press_key("right").unwrap();
}

/// The browse columns from the keyboard: the artists column's rows paint the
/// cursor ring, Enter on an artist mirrors the press and leaves the cursor on
/// the album column it opened, Enter on the album reaches the Tracks column,
/// Left/Right walk the plan, and the Tracks rows keep their select verb.
#[test]
fn browse_entity_rows_ring_and_enter_drills_into_the_next_column() {
    let (mut app, borders) = ring_probe();
    let ring = ring_color(riff_gui_theme::Palette::dark());
    app.press("id:nav-artists").unwrap();
    app.wait_for("id:column-artists >> label:Paper Lanterns")
        .expect("the artists root");
    focus_browse_stage(&mut app);

    let artists_row = app
        .screen()
        .id("id:column-artists >> id:entity-row >> nth=0")
        .unwrap();
    assert_eq!(
        top_border(&borders, artists_row),
        ring,
        "the traversal cursor rings the artists row"
    );

    app.press_key("enter").unwrap();
    app.wait_for("id:column-artist-albums >> label:Neon Tide")
        .expect("Enter drilled into the artist's albums");
    let albums_row = app
        .screen()
        .id("id:column-artist-albums >> id:entity-row >> nth=0")
        .unwrap();
    assert_eq!(
        top_border(&borders, albums_row),
        ring,
        "the cursor moved to the newly opened column's first row"
    );
    assert_ne!(
        top_border(
            &borders,
            app.screen()
                .id("id:column-artists >> id:entity-row >> nth=0")
                .unwrap()
        ),
        ring,
        "the parent column's row no longer holds the cursor"
    );

    app.press_key("enter").unwrap();
    app.wait_for("id:column-tracks >> text:Neon One")
        .expect("Enter on the album reached the Tracks column");
    let track_row = app
        .screen()
        .id("id:column-tracks >> id:track-row >> nth=0")
        .unwrap();
    assert_eq!(
        top_border(&borders, track_row),
        ring,
        "the Tracks column is reachable at the end of the drill"
    );

    app.press_key("left").unwrap();
    let albums_again = app
        .screen()
        .id("id:column-artist-albums >> id:entity-row >> nth=0")
        .unwrap();
    assert_eq!(
        top_border(&borders, albums_again),
        ring,
        "Left moves to the previous column"
    );
    assert_ne!(
        top_border(
            &borders,
            app.screen()
                .id("id:column-tracks >> id:track-row >> nth=0")
                .unwrap()
        ),
        ring,
        "the Tracks column lets the cursor go"
    );
    app.press_key("right").unwrap();
    let track_again = app
        .screen()
        .id("id:column-tracks >> id:track-row >> nth=0")
        .unwrap();
    assert_eq!(
        top_border(&borders, track_again),
        ring,
        "Right returns to the later column"
    );

    open_properties(&mut app);
    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("id:inspector >> text:Neon Two")
        .expect("Enter on a focused track row selects it");

    // Left walks back through the plan to the sidebar, and Right re-enters
    // at the last non-empty column with the row clamped.
    app.press_key("left").unwrap();
    app.press_key("left").unwrap();
    app.press_key("left").unwrap();
    app.press_key("right").unwrap();
    let clamped = app
        .screen()
        .id("id:column-tracks >> id:track-row >> nth=1")
        .unwrap();
    assert_eq!(
        top_border(&borders, clamped),
        ring,
        "the sidebar enters the Tracks column with its row clamped"
    );
}

/// The genres plan is four columns deep: genre, its artists, an artist's
/// albums, and the genre-scoped Tracks column. Enter walks all four from the
/// keyboard and the last Enter selects the focused track.
#[test]
fn the_genres_drill_reaches_the_tracks_column_from_the_keyboard() {
    let (mut app, borders) = ring_probe();
    let ring = ring_color(riff_gui_theme::Palette::dark());
    app.press("id:nav-genres").unwrap();
    app.wait_for("id:column-genres >> label:Ambient")
        .expect("the genres root");
    open_properties(&mut app);
    focus_browse_stage(&mut app);

    app.press_key("enter").unwrap();
    app.wait_for("id:column-genre-artists >> label:Paper Lanterns")
        .expect("Enter drilled into the genre's artists");
    app.press_key("enter").unwrap();
    app.wait_for("id:column-genre-artist-albums >> label:Neon Tide")
        .expect("Enter drilled into the artist's genre albums");
    app.press_key("enter").unwrap();
    app.wait_for("id:column-tracks >> label:/^Neon One/")
        .expect("Enter drilled into the genre-scoped tracks");

    let tracks = app
        .screen()
        .id("id:column-tracks >> id:track-row >> nth=0")
        .unwrap();
    assert_eq!(
        top_border(&borders, tracks),
        ring,
        "the fourth column holds the cursor"
    );
    app.press_key("enter").unwrap();
    app.wait_for("id:inspector >> text:Neon One")
        .expect("Enter on the focused track selects it");
}

/// A column reveals its own focused row: stepping past the artists root's
/// viewport scrolls the row into view.
#[test]
fn browse_entity_columns_reveal_the_focused_row() {
    let mut app = start_browse();
    app.press("id:nav-artists").unwrap();
    app.wait_for("id:column-artists >> label:Paper Lanterns")
        .expect("the artists root");
    assert_eq!(
        app.screen().count("label:Reveal Artist 35").unwrap(),
        0,
        "row 38 starts outside the viewport and its overscan"
    );

    focus_browse_stage(&mut app);
    for _ in 0..38 {
        app.press_key("down").unwrap();
    }
    app.wait_for("label:Reveal Artist 35")
        .expect("the focused row is scrolled into view");
}

/// The sort headers are native Tab stops with the palette ring, and Enter
/// takes or reverses the column's order. The entity A–Z control follows the
/// same rule and re-sorts its column.
#[test]
fn tab_reaches_the_sort_headers_and_enter_toggles_the_order() {
    let (mut app, borders) = ring_probe();
    let ring = ring_color(riff_gui_theme::Palette::dark());

    app.wait_for("id:header-artist").unwrap();
    tab_until_ring(&mut app, &borders, "id:header-artist", ring);
    app.press_key("enter").unwrap();
    app.wait_for("text:Artist \u{2191}")
        .expect("Enter takes the artist column's ascending order");
    app.press_key("enter").unwrap();
    app.wait_for("text:Artist \u{2193}")
        .expect("a second Enter reverses it");

    app.press("id:nav-artists").unwrap();
    app.wait_for("id:column-artists >> label:Paper Lanterns")
        .expect("the artists root");
    app.wait_for("id:entity-sort").unwrap();
    // One arrow step moves the platform's keyboard focus to the shell's
    // anchor, so Tab starts from a live stop after the stage switch.
    app.press_key("down").unwrap();
    tab_until_ring(&mut app, &borders, "id:entity-sort", ring);
    app.press_key("enter").unwrap();
    app.wait_for("id:entity-sort >> text:Z\u{2013}A")
        .expect("Enter flips the entity column's direction");
    app.wait_for("id:column-artists >> label:Reveal Artist 39")
        .expect("the entity rows re-sort with the new direction");
}

/// The search: the titlebar field's write filters the flat listing in real
/// time (the pump retargets the listing and the window reset is announced),
/// a needle nothing matches paints the empty block with the needle quoted
/// in its hint, and the Escape flow restores the full list and clears the
/// needle.
#[test]
fn the_search_filters_the_flat_list_and_escape_restores() {
    let mut app = start_browse();
    app.wait_for("text:Paper Heart")
        .expect("the full flat list");
    app.wait_for("text:Golden One")
        .expect("the other albums' rows");

    app.press("id:set-query").unwrap();
    app.wait_for_gone("text:Paper Heart", Duration::from_secs(2))
        .expect("the needle filtered the listing");
    app.wait_for("text:Neon One").expect("the matching rows");
    app.wait_for("text:needle neon")
        .expect("the needle's signal mirror");

    // A needle the store matches nothing against: the listing empties and
    // the shared empty block paints the filtered copy, the needle quoted in
    // the hint — the copy only the filtered branch produces.
    app.press("id:set-nomatch-query").unwrap();
    app.wait_for("text:No matching tracks")
        .expect("the filtered empty title");
    app.wait_for(&format!(
        "text:Nothing in your library matches '{NO_MATCH_NEEDLE}'."
    ))
    .expect("the filtered hint quotes the needle");
    app.wait_for_gone("text:Neon One", Duration::from_secs(2))
        .expect("the filtered rows went with the listing");

    app.press("id:escape-query").unwrap();
    app.wait_for("text:Paper Heart")
        .expect("the full list restored");
    app.wait_for("text:needle ").expect("the needle cleared");
}

/// A sidebar row lands on the Library view with the search gone from both
/// sides: the session query (the listing unfilters) and the render mirror
/// (the visible field empties). A session-only clear leaves the mirror stale,
/// so the field keeps its needle and Escape keeps consuming it.
#[test]
fn a_sidebar_row_clears_the_search_mirror_and_the_visible_field() {
    let mut app = start_browse();
    app.wait_for("text:Paper Heart")
        .expect("the full flat list");
    app.type_text("id:search", "neon").unwrap();
    app.wait_for("text:needle neon")
        .expect("the needle filters the listing");

    app.press("id:nav-artists").unwrap();
    app.wait_for("text:needle ")
        .expect("the nav write clears the render mirror");
    assert_eq!(
        app.screen().input_text("id:search").unwrap(),
        Some(""),
        "the visible field remounts empty"
    );
    app.wait_for("label:Quiet Foxes")
        .expect("the unfiltered artists root returns every artist");
}

/// The search over the entity stages: the artists root filters to the
/// store's hit artists under the same needle.
#[test]
fn the_search_filters_the_artists_root_to_the_hits() {
    let mut app = start_browse();
    app.press("id:nav-artists").unwrap();
    app.wait_for("label:Amber Signals")
        .expect("the unfiltered root");

    app.press("id:set-query").unwrap();
    app.wait_for_gone("label:Amber Signals", Duration::from_secs(2))
        .expect("the non-hit artists filtered away");
    app.wait_for("label:Paper Lanterns")
        .expect("the hit artist stands");

    app.press("id:escape-query").unwrap();
    app.wait_for("label:Amber Signals")
        .expect("the root restored");
}

/// The search over the Genres root: the genre list narrows to the genres
/// carrying a hit track, and each row's count line is the hit-scoped count
/// (two tracks, not the genre's four).
#[test]
fn the_search_filters_the_genres_root_to_the_hits() {
    let mut app = start_browse();
    app.press("id:nav-genres").unwrap();
    app.wait_for("id:column-genres >> label:Ambient")
        .expect("the unfiltered root");
    app.wait_for("id:column-genres >> label:Jazz")
        .expect("the second genre");
    app.wait_for("id:column-genres >> text:4 tracks")
        .expect("the unfiltered count line");

    app.press("id:set-query").unwrap();
    app.wait_for_gone("id:column-genres >> label:Jazz", Duration::from_secs(2))
        .expect("the genre with no hit track filtered away");
    app.wait_for("id:column-genres >> label:Ambient")
        .expect("the hit genre stands");
    app.wait_for("id:column-genres >> text:2 tracks")
        .expect("the hit-scoped count line");

    app.press("id:escape-query").unwrap();
    app.wait_for("id:column-genres >> label:Jazz")
        .expect("the root restored");
    app.wait_for("id:column-genres >> text:4 tracks")
        .expect("the unfiltered count line restored");
}

/// The search over the genre drills: the artists holding a genre-scoped hit
/// stand, the rest filter away, and the artist's albums column keeps only
/// the hit ones.
#[test]
fn the_search_filters_the_genre_drills_to_the_hits() {
    let mut app = start_browse();
    app.press("id:nav-genres").unwrap();
    app.press("id:column-genres >> id:entity-row >> nth=0")
        .unwrap();
    app.wait_for("id:column-genre-artists >> label:Paper Lanterns")
        .expect("the genre's artists");
    app.wait_for("id:column-genre-artists >> label:Amber Signals")
        .expect("the second artist");

    app.press("id:set-query").unwrap();
    app.wait_for_gone(
        "id:column-genre-artists >> label:Amber Signals",
        Duration::from_secs(2),
    )
    .expect("the artist with no genre-scoped hit filtered away");
    app.wait_for("id:column-genre-artists >> label:Paper Lanterns")
        .expect("the hit artist stands");

    app.press("id:column-genre-artists >> id:entity-row >> nth=0")
        .unwrap();
    app.wait_for("id:column-genre-artist-albums >> label:Neon Tide")
        .expect("the hit album stands");
    app.wait_for_gone(
        "id:column-genre-artist-albums >> label:Paper Hearts",
        Duration::from_secs(2),
    )
    .expect("the album with no genre-scoped hit filtered away");

    app.press("id:escape-query").unwrap();
    app.wait_for("id:column-genre-artists >> label:Amber Signals")
        .expect("the artists restored");
    app.wait_for("id:column-genre-artist-albums >> label:Paper Hearts")
        .expect("the albums restored");
}

/// The Escape restore with the field focused: the needle rides the
/// trigger button (a headless engine has no typing surface), mod+k puts
/// the keyboard focus in the field, and Escape - bound `When::Always`, the
/// native input's own raw key path being custom-view-only - clears the
/// needle, restores the full list and empties the field itself. A second
/// Escape on the now-empty query falls through to the cursor layer and
/// changes nothing else.
#[test]
fn escape_with_the_field_focused_restores_the_full_list() {
    let mut app = start_browse();
    app.wait_for("text:Paper Heart")
        .expect("the full flat list");

    app.press("id:set-query").unwrap();
    app.wait_for("text:needle neon").expect("the needle set");
    app.wait_for_gone("text:Paper Heart", Duration::from_secs(2))
        .expect("the listing filtered");

    app.press_key("mod+k").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for("text:needle ").expect("the needle cleared");
    app.wait_for("text:Paper Heart")
        .expect("the full list restored");
    assert_eq!(
        app.screen().input_text("id:search").unwrap(),
        Some(""),
        "the focused field's Escape goes through the same clears-and-remount path"
    );

    app.press_key("escape").unwrap();
    app.wait_for("id:track-list").expect("the view stays");
    assert_eq!(
        app.screen().input_text("id:search").unwrap(),
        Some(""),
        "the empty query's Escape is idempotent for the field"
    );
}

/// The search's own Escape layer: the session query clears, the visible
/// field text clears (the epoch remount, asserted through the input), the
/// unfiltered listing returns and the selected track stays valid — its
/// inspector readout does not fall away with the needle.
#[test]
fn escape_clears_the_query_and_the_visible_field_text() {
    let mut app = start_browse();
    app.wait_for("text:Paper Heart")
        .expect("the full flat list");

    // A selection the query must not invalidate.
    open_properties(&mut app);
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:inspector >> text:Neon One")
        .expect("the first row's selection readout");

    // Typed through the real field: the visible text is what the remount
    // has to empty.
    app.type_text("id:search", "neon").unwrap();
    app.wait_for("text:needle neon")
        .expect("the field's keystroke reached the session mirror");
    app.wait_for_gone("text:Paper Heart", Duration::from_secs(2))
        .expect("the needle filtered the listing");
    assert_eq!(
        app.screen().input_text("id:search").unwrap(),
        Some("neon"),
        "the field holds what was typed"
    );

    app.press_key("escape").unwrap();
    app.wait_for("text:needle ")
        .expect("the session query cleared");
    app.wait_for("text:Paper Heart")
        .expect("the unfiltered listing restored");
    assert_eq!(
        app.screen().input_text("id:search").unwrap(),
        Some(""),
        "Escape empties the visible field"
    );
    app.wait_for("id:inspector >> text:Neon One")
        .expect("the selection stays valid after the query clears");
}

/// The pill's discoverability: its documented placeholder and the muted
/// Ctrl+K hint, which hides while the field is focused or carries a query.
#[test]
fn the_search_pill_shows_its_placeholder_and_the_ctrl_k_hint() {
    let mut app = start_browse();
    app.wait_for("id:search-hint")
        .expect("the pill carries the shortcut hint");
    assert!(
        app.screen().texts().join("\n").contains("Ctrl+K"),
        "the hint names the shortcut"
    );
    app.wait_for("text:Search your library…")
        .expect("the field's documented placeholder");
    assert_eq!(app.screen().input_text("id:search").unwrap(), Some(""));

    app.press_key("mod+k").unwrap();
    app.wait_for_gone("id:search-hint", Duration::from_secs(2))
        .expect("the hint hides while the field is focused");
    app.type_text("id:search", "neon").unwrap();
    app.wait_for_gone("id:search-hint", Duration::from_secs(2))
        .expect("the hint stays hidden while the field carries a query");
    app.press_key("escape").unwrap();
    app.wait_for("id:search-hint")
        .expect("the hint returns once the field is empty and blurred");
}

/// Ctrl+K and the first non-empty keystroke are one retarget: both land
/// the Library listing with no opened list, from Settings, from Now
/// Playing, over an opened smart list, and from a Settings keystroke — no
/// screen keeps filtering a listing the listener cannot see.
#[test]
fn ctrl_k_and_typing_land_the_library_listing_from_another_view() {
    let mut app = start_browse();

    // Settings: the stage is the Settings page, the listing is not there.
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings").expect("Settings opened");
    app.press_key("mod+k").unwrap();
    app.wait_for("id:track-list")
        .expect("Ctrl+K landed the Library listing");
    app.wait_for("text:/open: None/")
        .expect("no opened list stands over the listing");
    app.wait_for(r"text:/library_section: AllTracks, browser_path: \[\]/")
        .expect("the nav mirror landed on the All Tracks root");

    // Now Playing: same landing.
    app.press("id:player-now-playing").unwrap();
    app.wait_for("id:now-playing").expect("Now Playing opened");
    app.press_key("mod+k").unwrap();
    app.wait_for("id:track-list")
        .expect("Ctrl+K left Now Playing for the listing");
    app.wait_for("text:/open: None/").unwrap();
    app.wait_for(r"text:/library_section: AllTracks, browser_path: \[\]/")
        .expect("the nav mirror landed on the All Tracks root");

    // An opened list does not survive it either.
    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.press("id:nav-favorites").unwrap();
    app.wait_for("text:/open: Some.SmartList.Favorites../")
        .expect("the smart list opened");
    app.wait_for_gone("id:track-list", Duration::from_secs(2))
        .expect("the opened list took the stage");
    app.press_key("mod+k").unwrap();
    app.wait_for("id:track-list")
        .expect("Ctrl+K closed the opened list");
    app.wait_for("text:/open: None/")
        .expect("the nav mirror closed with the session");

    // The first non-empty keystroke does the same: typing in Settings
    // lands the listing the query filters.
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings").unwrap();
    app.type_text("id:search", "neon").unwrap();
    app.wait_for("id:track-list")
        .expect("the first keystroke landed the Library listing");
    app.wait_for(r"text:/library_section: AllTracks, browser_path: \[\]/")
        .expect("the nav mirror landed on the All Tracks root");
    app.wait_for("text:needle neon")
        .expect("the retarget keeps the needle being typed");
}

/// The dispatcher's order across two layers: an armed band closes before a
/// live search query, and the next Escape reaches the query. Settings
/// staying open after the query clears is ticket 09's layer (still false
/// here), so this test pins only the order it owns.
#[test]
fn escape_closes_the_armed_band_before_it_clears_the_query() {
    let mut app = start_browse();
    app.type_text("id:search", "neon").unwrap();
    app.wait_for("text:needle neon").expect("the needle set");

    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings").expect("Settings opened");
    app.press("id:library-clear").unwrap();
    app.wait_for("id:library-clear-band")
        .expect("the clear band is armed");

    // Layer 3 (armed confirmation) sits above layer 6 (search).
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:library-clear-band", Duration::from_secs(2))
        .expect("Escape closed the band");
    app.wait_for("id:settings")
        .expect("the band's layer leaves the surface under it");
    app.wait_for("text:needle neon")
        .expect("the query survives the band's Escape");

    // The next Escape reaches the search layer.
    app.press_key("escape").unwrap();
    app.wait_for("text:needle ").expect("the query cleared");
    assert_eq!(
        app.screen().input_text("id:search").unwrap(),
        Some(""),
        "the visible field is empty too"
    );
    app.wait_for("id:settings")
        .expect("closing Settings is layer 7, ticket 09's");
}

/// The playlist's inline bands: layer 4's rename band cancels first, and
/// layer 3's armed delete band closes while the playlist stays open.
#[test]
fn escape_closes_the_playlist_edit_bands_without_leaving_the_playlist() {
    // The shell probe's default headless viewport is the phone; the
    // playlist header's actions need the desktop stage beside the sidebar.
    let mut wide = desktop();
    wide.viewport = size(px(1280.0), px(800.0));
    let mut app = Headless::start(wide).unwrap();
    app.wait_for("id:sidebar-view").unwrap();
    // The playlist row arrives with the pump's priming tick, not at mount.
    app.press("id:rail-tab-playlists").unwrap();
    app.wait_for("id:playlists-pane").unwrap();
    app.wait_for("label:Mix").unwrap();
    app.wait_for("id:nav-list-mix >> text:3").unwrap();

    app.press("id:nav-list-mix").unwrap();
    app.wait_for("id:playlist-header")
        .expect("the playlist opened");

    app.press("id:playlist-rename").unwrap();
    app.wait_for("id:playlist-rename-band")
        .expect("the rename band opened");
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:playlist-rename-band", Duration::from_secs(2))
        .expect("Escape cancelled the rename");
    app.wait_for("id:playlist-header")
        .expect("the playlist keeps the stage");

    app.press("id:playlist-delete").unwrap();
    app.wait_for("id:playlist-delete-band")
        .expect("the delete band is armed");
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:playlist-delete-band", Duration::from_secs(2))
        .expect("Escape disarmed the delete");
    app.wait_for("id:playlist-header")
        .expect("the band's Escape deletes nothing");
}

/// Escape's last layer: with no query and no band open, the traversal
/// cursor clears — the chrome ring drops back to its reserved transparent
/// hairline.
#[test]
fn escape_with_nothing_open_clears_the_traversal_cursor() {
    let (mut app, borders) = ring_probe();
    let search = app.screen().id("id:search").unwrap();
    let ring = ring_color(riff_gui_theme::Palette::dark());

    app.press_key("down").unwrap();
    assert_eq!(
        top_border(&borders, search),
        ring,
        "the first step rings the Search chrome slot"
    );

    app.press_key("escape").unwrap();
    assert_ne!(
        top_border(&borders, search),
        ring,
        "Escape with nothing open clears the cursor"
    );
}

/// The Folders tree: roots from the session's registered paths, children
/// read only when a folder expands (lazy — nothing below the roots before
/// the press), and the tracks directly inside an expanded folder.
#[test]
fn the_folder_tree_loads_children_on_expand() {
    let mut app = start_browse();
    app.press("id:nav-folders").unwrap();
    app.wait_for("id:folder-tree")
        .expect("the folder stage mounted");
    app.wait_for("label:music-lib")
        .expect("the registered root");
    app.wait_for_gone("label:Paper Lanterns", Duration::from_secs(2))
        .expect("nothing below the roots before the expansion");

    app.press("id:folder-row >> nth=0").unwrap();
    app.wait_for("label:Paper Lanterns")
        .expect("the child read at expand time");
    app.wait_for("label:Amber Signals").expect("both children");

    app.press("id:folder-row >> nth=1").unwrap();
    app.wait_for("label:Neon Tide")
        .expect("the album folder read at expand time");

    app.press("id:folder-row >> nth=2").unwrap();
    app.wait_for("text:Neon One")
        .expect("the album folder's direct tracks");
    app.wait_for("text:Neon Two").expect("both of them");
}

/// A folder row wants the cover of the directory it *is*: the roots on mount,
/// and a child's directory when it expands. The tree then paints a
/// `cover.jpg` / `cover.png` found there in place of the folder glyph.
#[test]
fn the_folder_tree_wants_each_rows_own_cover() {
    let mut app = start_browse();
    app.press("id:nav-folders").unwrap();
    app.wait_for("id:folder-tree")
        .expect("the folder stage mounted");
    app.wait_for("label:music-lib")
        .expect("the registered root");

    app.press("id:read-folder-requests").unwrap();
    app.wait_for("text:folders music-lib")
        .expect("the root asks for its own directory's cover");

    app.press("id:folder-row >> nth=0").unwrap();
    app.wait_for("label:Paper Lanterns")
        .expect("the children rendered at expand time");
    app.press("id:read-folder-requests").unwrap();
    app.wait_for("text:folders Amber Signals,Paper Lanterns,music-lib")
        .expect("the expanded children ask for their own covers too");

    // Drill to an album so its direct track rows render.
    app.press("id:folder-row >> nth=1").unwrap();
    app.wait_for("label:Neon Tide")
        .expect("the album folder rendered");
    app.press("id:folder-row >> nth=2").unwrap();
    app.wait_for("text:Neon One")
        .expect("the album's direct tracks rendered");
    app.wait_for("id:folder-tree >> id:row-cover >> id:cover-placeholder")
        .expect("the direct tracks start on the placeholder");

    app.press("id:serve-folder-covers").unwrap();
    app.wait_for("id:folder-row >> nth=0 >> id:folder-cover-image")
        .expect("the root's cover replaces the folder glyph once it arrives");
    app.wait_for_gone(
        "id:folder-tree >> id:row-cover >> id:cover-placeholder",
        Duration::from_secs(2),
    )
    .expect("the direct tracks paint a cover instead of the music glyph");
}

/// A single press selects an upcoming row; a second press plays it now
/// (F6). Play Next is an explicit menu verb, reachable by pointer and by
/// Shift+F10, and the row's description teaches both press verbs.
#[test]
fn pressing_an_upcoming_row_selects_and_a_second_press_plays_it_now() {
    let mut app = Headless::start(queue_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for(
        "text:/queue-keys state=Playing shuffle=false current=/music/probe/000.wav upnext=7/",
    )
    .expect("the queue projection primed its current and upcoming window");
    app.press("id:queue-toggle").unwrap();
    app.wait_for("id:queue-row >> nth=2").unwrap();
    assert_eq!(
        app.screen()
            .accessibility_description("id:queue-row >> nth=2")
            .unwrap()
            .as_deref(),
        Some("Single press selects. Double press plays now. Shift+F10 opens Play next."),
        "the row's description names both press verbs and the Play next menu key"
    );

    let titles = queue_probe_titles();
    let before = queue_order(app.screen(), "id:queue-panel", &titles);
    assert_eq!(before.len(), 8, "the pinned row plus seven upcoming rows");

    // Upcoming window position 2 is the third upcoming row.
    app.press("id:queue-row >> nth=2").unwrap();
    assert_eq!(
        queue_order(app.screen(), "id:queue-panel", &titles),
        before,
        "a single press only selects the row"
    );

    // The remove icon rests invisible; the row's own hover reveals it.
    let remove = "id:queue-panel >> id:queue-row >> nth=2 >> id:queue-remove";
    assert_eq!(
        app.screen().view_style(remove).unwrap().unwrap().opacity,
        0.0,
        "the remove icon is invisible at rest"
    );
    app.hover("id:queue-panel >> id:queue-row >> nth=2")
        .unwrap();
    app.wait_until(
        "hovering the row reveals its remove icon",
        Duration::from_secs(2),
        move |screen| {
            screen
                .view_style(remove)
                .ok()
                .flatten()
                .is_some_and(|style| style.opacity > 0.9)
        },
    )
    .unwrap();

    // The pointer menu carries the row verbs; Play next promotes the row.
    app.right_click("id:queue-row >> nth=2").unwrap();
    let menu = app.menu().expect("right-click opens the row's menu");
    let labels: Vec<&str> = menu.iter().map(|entry| entry.label.as_str()).collect();
    for expected in ["Play now", "Play next", "Remove from queue"] {
        assert!(
            labels.contains(&expected),
            "the queue row menu carries `{expected}`, got {labels:?}"
        );
    }
    app.close_menu().unwrap();

    app.press_key("shift+f10").unwrap();
    let menu = app.menu().expect("Shift+F10 opens the focused row's menu");
    let labels: Vec<&str> = menu.iter().map(|entry| entry.label.as_str()).collect();
    for expected in ["Play now", "Play next", "Remove from queue"] {
        assert!(
            labels.contains(&expected),
            "the keyboard menu carries `{expected}`, got {labels:?}"
        );
    }
    app.choose_menu_item("Play next").unwrap();

    let promoted = before[3].clone();
    let expected = vec![
        before[0].clone(),
        promoted,
        before[1].clone(),
        before[2].clone(),
        before[4].clone(),
        before[5].clone(),
        before[6].clone(),
        before[7].clone(),
    ];
    let wait_titles = titles.clone();
    app.wait_until(
        "Play next moves the row to the first upcoming position",
        Duration::from_secs(3),
        move |screen| queue_order(screen, "id:queue-panel", &wait_titles) == expected,
    )
    .unwrap();

    // A double press on the row now at the first upcoming position plays it
    // now rather than reordering the queue. The pause keeps the earlier
    // single press outside the double-click interval.
    std::thread::sleep(Duration::from_millis(600));
    app.press("id:queue-row >> nth=0").unwrap();
    app.press("id:queue-row >> nth=0").unwrap();
    app.wait_for(
        "text:/queue-keys state=Playing shuffle=false current=/music/probe/003.wav upnext=0/",
    )
    .expect("the second press plays the row's track now");
}

/// The heart is its own labeled, checkable Tab stop (F14): assistive
/// technologies hear Favorite plus its checked state, and the native focus
/// ring paints the one token every control uses.
#[test]
fn the_favorite_heart_is_a_labeled_checkable_tab_stop() {
    let expected = ring_color(riff_gui_theme::Palette::dark());
    let (mut app, borders) = ring_probe();
    let heart = "id:track-row >> nth=0 >> id:row-favorite";
    app.wait_for("id:track-row >> nth=0 >> label:Favorite")
        .expect("the heart names itself for assistive technologies");
    assert_eq!(
        app.screen().accessibility_state(heart).unwrap().checked,
        Some(Checked::False),
        "the heart reports the track's favorite flag as a checked state"
    );

    let focused = tab_until_ring(&mut app, &borders, heart, expected);
    assert_eq!(
        top_border(&borders, focused),
        expected,
        "Tab reaches the heart and paints the focus ring"
    );
}

/// F is the focused track's favorite key (F14): the same durable write the
/// context menu and the heart make, without opening the menu.
#[test]
fn f_toggles_the_focused_tracks_favorite() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("text:Probe 000").unwrap();
    focus_flat_row(&mut app, 1);

    app.press_key("f").unwrap();
    app.press("id:read-favorites").unwrap();
    app.wait_for("text:/favorites .*001\\.wav true/")
        .expect("F wrote the focused row's favorite flag");
}

/// A double-click plays the folder's whole subtree (F7); the single press it
/// starts with still toggles and selects the row.
#[test]
fn double_clicking_a_folder_plays_its_subtree() {
    let mut app = start_folders();
    app.press("id:folder-row >> nth=0").unwrap();
    app.press("id:folder-row >> nth=0").unwrap();

    app.wait_for("label:Pause")
        .expect("the double-click started the folder's subtree");
    app.wait_for("label:Paper Lanterns")
        .expect("the first press of the pair expanded the root");
    app.press("id:queue-toggle").unwrap();
    app.wait_for("id:queue-panel >> id:queue-current")
        .expect("the subtree replaced the queue");
    assert!(
        app.screen().count("id:queue-row").unwrap() >= 1,
        "the queue holds the rest of the subtree"
    );
}

/// The Folders stage over the browse probe: the tree mounted at the
/// registered root and its flattened targets cached.
fn start_folders() -> Headless {
    let mut app = start_browse();
    app.press("id:nav-folders").unwrap();
    app.wait_for("id:folder-tree").unwrap();
    app.wait_for("label:music-lib").expect("the root target");
    app
}

/// Steps from nothing through the eleven chrome slots, the left rail's
/// first tab and the pane's first row into the tree's root row.
fn focus_folder_root(app: &mut Headless) {
    for _ in 0..(11 + 1) {
        app.press_key("down").unwrap();
    }
    app.press_key("right").unwrap();
    app.press_key("right").unwrap();
}

/// The keyboard path to the probe's direct tracks: expand the root, enter
/// Paper Lanterns, expand it, enter Neon Tide, expand it, and enter its first
/// direct track. Leaves the cursor on `Neon One` (flattened row 3).
fn focus_first_folder_track(app: &mut Headless) {
    focus_folder_root(app);
    app.press_key("right").unwrap();
    app.wait_for("label:Paper Lanterns")
        .expect("Right expanded the root");
    app.press_key("right").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("label:Neon Tide")
        .expect("the artist folder expanded");
    app.press_key("right").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:Neon One")
        .expect("the album folder expanded");
    app.press_key("right").unwrap();
}

/// Right expands a collapsed folder and stays; a second Right enters its
/// first child; Left collapses an expanded folder and stays, or climbs to
/// the parent from a collapsed one; Enter and Space toggle and select.
#[test]
fn the_folder_cursor_expands_enters_collapses_and_toggles() {
    let mut app = start_folders();
    focus_folder_root(&mut app);

    app.press_key("right").unwrap();
    app.wait_for("label:Paper Lanterns")
        .expect("Right expanded the root and stayed on it");

    app.press_key("right").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("label:Neon Tide")
        .expect("Right entered the first child and expanded it");

    app.press_key("left").unwrap();
    app.wait_for_gone("label:Neon Tide", Duration::from_secs(2))
        .expect("Left collapsed the expanded folder and stayed on it");

    app.press_key("left").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for_gone("label:Paper Lanterns", Duration::from_secs(2))
        .expect("Left climbed to the root; Enter toggled it shut");
    let root = app
        .screen()
        .view_style("id:folder-tree >> id:folder-row >> nth=0")
        .unwrap()
        .expect("the root row");
    assert!(
        root.background_color.is_some(),
        "Enter toggling a folder also selects it"
    );

    app.press_key("enter").unwrap();
    app.wait_for("label:Paper Lanterns")
        .expect("Enter toggles the folder open again");
    app.press_key("space").unwrap();
    app.wait_for_gone("label:Paper Lanterns", Duration::from_secs(2))
        .expect("Space toggles the folder shut");
}

/// Enter on a direct track selects it (Properties follows) and Ctrl+Enter
/// plays it — the shared track verbs, resolved through the cached targets.
#[test]
fn enter_on_a_folder_track_selects_it_and_ctrl_enter_plays_it() {
    let mut app = start_folders();
    open_properties(&mut app);
    focus_first_folder_track(&mut app);

    app.press_key("enter").unwrap();
    app.wait_for("id:inspector >> text:Neon One")
        .expect("Enter selected the focused direct track");

    app.press_key("ctrl+enter").unwrap();
    app.wait_for("label:Pause")
        .expect("Ctrl+Enter played the focused folder track");
    app.press("id:queue-toggle").unwrap();
    app.wait_for("id:queue-panel >> label:Neon One")
        .expect("the queue holds the folder track, not a neighbour");
}

/// Shift+Enter and Ctrl+Shift+Enter on a folder track insert it to play next
/// and append it to the queue, the same verbs the flat listing exposes.
#[test]
fn the_folder_track_uses_the_shared_queue_verbs() {
    let mut app = start_folders();
    focus_first_folder_track(&mut app);

    app.press_key("ctrl+enter").unwrap();
    app.wait_for("label:Pause")
        .expect("the first folder track becomes the current track");

    app.press_key("down").unwrap();
    app.press_key("shift+enter").unwrap();
    app.press_key("ctrl+shift+enter").unwrap();

    app.press("id:queue-toggle").unwrap();
    app.wait_for("id:queue-panel >> label:Neon Two")
        .expect("both queued rows name the focused track");
    app.wait_for("id:queue-row >> nth=1")
        .expect("both queued rows are drawn");
    assert_eq!(
        app.screen().count("id:queue-row").unwrap(),
        2,
        "Shift+Enter inserted and Ctrl+Shift+Enter appended the focused track"
    );
    let next = bounds_of(&app, app.screen().id("id:queue-row >> nth=0").unwrap());
    let appended = bounds_of(&app, app.screen().id("id:queue-row >> nth=1").unwrap());
    assert!(
        next.1 < appended.1,
        "Play Next lands above Add to Queue, as on every other listing"
    );
}

/// Shift+F10 opens the focused folder track's context menu, and selecting an
/// item acts on that track — not on whatever the pointer last selected.
#[test]
fn shift_f10_opens_the_folder_tracks_menu() {
    let mut app = start_folders();
    open_properties(&mut app);
    focus_first_folder_track(&mut app);

    app.press_key("shift+f10").unwrap();
    let menu = app.menu().expect("Shift+F10 opens the focused row's menu");
    let labels: Vec<&str> = menu.iter().map(|entry| entry.label.as_str()).collect();
    for expected in ["Play", "Play Next", "Add to Queue"] {
        assert!(
            labels.contains(&expected),
            "the folder track's menu carries `{expected}`, got {labels:?}"
        );
    }
    app.wait_for("id:inspector >> text:Neon One")
        .expect("opening the menu selects the focused track first");

    app.choose_menu_item("Play Next").unwrap();
    app.press("id:queue-toggle").unwrap();
    app.wait_for("id:queue-panel >> label:Neon One")
        .expect("the queued row is the focused one");
}

/// Left on a direct track climbs to its parent folder row; Enter there
/// collapses that folder, so the track rows vanish.
#[test]
fn left_on_a_folder_track_lands_on_its_parent_folder() {
    let mut app = start_folders();
    focus_first_folder_track(&mut app);

    app.press_key("down").unwrap();
    app.press_key("left").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for_gone("id:folder-tree >> text:Neon One", Duration::from_secs(2))
        .expect("Left landed on Neon Tide and Enter collapsed it");
}

/// A query that prunes the tree reshapes the cached targets; a cursor deep in
/// the tree is clamped onto a live row, and an emptied tree clears it — the
/// next step enters the chrome, never a phantom row.
#[test]
fn a_query_prunes_the_folder_tree_and_clears_the_cursor() {
    let (mut app, borders) = ring_probe();
    app.press("id:nav-folders").unwrap();
    app.wait_for("id:folder-tree").unwrap();
    app.wait_for("label:music-lib").unwrap();
    focus_first_folder_track(&mut app);
    // Row 4: Neon Two, the second direct track.
    app.press_key("down").unwrap();

    // An expansion change shrinks the list under the cursor: the album's
    // tracks go, and the cursor clamps onto the live row that took row 4 —
    // Amber Signals, the tree's last visible folder row (row 3).
    app.press("id:folder-row >> nth=2").unwrap();
    app.wait_for_gone("id:folder-tree >> text:Neon One", Duration::from_secs(2))
        .expect("the album folder collapsed");
    let expected = ring_color(riff_gui_theme::Palette::dark());
    let clamped = app
        .screen()
        .id("id:folder-tree >> id:folder-row >> nth=3")
        .unwrap();
    assert_eq!(
        top_border(&borders, clamped),
        expected,
        "the shrunken list clamps the cursor onto a live folder row"
    );

    // The no-match query prunes every folder: the target list empties and the
    // cursor clears.
    app.press("id:set-nomatch-query").unwrap();
    app.wait_for_gone("id:folder-tree >> id:folder-row", Duration::from_secs(2))
        .expect("the query pruned every folder target");

    app.press_key("down").unwrap();
    let search = app.screen().id("id:search").unwrap();
    assert_eq!(
        top_border(&borders, search),
        expected,
        "the cleared cursor steps to the chrome instead of a phantom tree row"
    );
}

/// Stepping past the viewport reveals the focused row: the tree scrolls its
/// scroll region by the flattened row's offset.
#[test]
fn the_folder_cursor_reveals_the_focused_row_past_the_viewport() {
    let (mut app, borders) = ring_probe();
    app.press("id:nav-folders").unwrap();
    app.wait_for("id:folder-tree").unwrap();
    app.wait_for("label:music-lib").unwrap();
    focus_first_folder_track(&mut app);

    // 40 rows down from the first track: the track-row at nth=40, titled
    // `Reveal 38`, sits far below an 800 px window.
    for _ in 0..40 {
        app.press_key("down").unwrap();
    }
    app.wait_for("text:Reveal 38")
        .expect("the deep track target is rendered");
    let row = app
        .screen()
        .id("id:folder-tree >> id:track-row >> nth=40")
        .unwrap();
    assert_eq!(
        top_border(&borders, row),
        ring_color(riff_gui_theme::Palette::dark()),
        "the reveal's row is the cursor's row"
    );

    let tree = app.screen().id("id:folder-tree").unwrap();
    let (_, tree_top, _, tree_bottom) = bounds_of(&app, tree);
    let (_, row_top, _, row_bottom) = bounds_of(&app, row);
    assert!(
        row_top >= tree_top - 1.0 && row_bottom <= tree_bottom + 1.0,
        "the focused row is inside the tree's viewport (row {row_top}..{row_bottom}, tree {tree_top}..{tree_bottom})"
    );
}

/// The tree paints the cursor ring on a folder row and a direct track row
/// (and the native Tab ring on the Tab stop the folder row remains).
#[test]
fn the_folder_cursor_rings_folder_and_track_rows() {
    let (mut app, borders) = ring_probe();
    app.press("id:nav-folders").unwrap();
    app.wait_for("id:folder-tree").unwrap();
    app.wait_for("label:music-lib").unwrap();
    let expected = ring_color(riff_gui_theme::Palette::dark());

    focus_folder_root(&mut app);
    let root = app
        .screen()
        .id("id:folder-tree >> id:folder-row >> nth=0")
        .unwrap();
    assert_eq!(
        top_border(&borders, root),
        expected,
        "the cursor rings the focused folder row"
    );

    // Six Rights from the root reach the album's first direct track.
    for _ in 0..6 {
        app.press_key("right").unwrap();
    }
    app.wait_for("text:Neon One").unwrap();
    let track = app
        .screen()
        .id("id:folder-tree >> id:track-row >> nth=0")
        .unwrap();
    assert_eq!(
        top_border(&borders, track),
        expected,
        "the cursor rings the focused direct track row"
    );

    // The folder row is still a native Tab stop: Tab surrenders the cursor
    // and the core's focus-visible ring paints the same token.
    app.press_key("tab").unwrap();
    let focused = tab_until_ring(
        &mut app,
        &borders,
        "id:folder-tree >> id:folder-row >> nth=1",
        expected,
    );
    assert_eq!(
        top_border(&borders, focused),
        expected,
        "a folder row keeps its native Tab ring"
    );
}

/// The scroll memory: the flat stage's position survives a stage switch —
/// scroll deep, drill away, come back, and the remembered first row is at
/// the top again.
#[test]
fn a_stage_switch_restores_the_remembered_scroll() {
    let mut app = start_browse();
    app.wait_for("text:Neon One").expect("the flat list primed");
    // The stage's first pump tick remounts the slot (the total lands), so
    // the scroll waits out that commit the way the N6 drive settled first.
    std::thread::sleep(Duration::from_millis(400));

    for _ in 0..3 {
        app.scroll("id:track-list", px(1000.0)).unwrap();
    }
    app.wait_for("text:Filler 065").expect("scrolled deep");

    app.press("id:nav-artists").unwrap();
    app.wait_for("label:Paper Lanterns")
        .expect("away on the artists stage");

    app.press("id:nav-all-tracks").unwrap();
    app.wait_for("text:Filler 065")
        .expect("the remembered row back in view");
}

/// The Folders tree keeps its content offset across a stage switch, the way
/// the virtual listings keep their first row.
#[test]
fn the_folder_tree_restores_its_scroll_offset() {
    let mut app = start_browse();
    app.press("id:nav-folders").unwrap();
    app.wait_for("id:folder-tree").unwrap();
    app.wait_for("label:music-lib").unwrap();
    app.press("id:folder-row >> nth=0").unwrap();
    app.wait_for("label:Paper Lanterns").unwrap();
    app.press("id:folder-row >> nth=1").unwrap();
    app.wait_for("label:Neon Tide").unwrap();
    app.press("id:folder-row >> nth=2").unwrap();
    app.wait_for("text:Neon One").unwrap();

    app.scroll("id:folder-tree", px(1600.0)).unwrap();
    app.wait_until(
        "the tree scrolled to the deep direct tracks",
        Duration::from_secs(2),
        |screen| text_is_inside_list(screen, "id:folder-tree", "Reveal 38"),
    )
    .expect("the scroll moved the deep rows into the viewport");

    app.press("id:nav-artists").unwrap();
    app.wait_for("label:Paper Lanterns").unwrap();
    app.press("id:nav-folders").unwrap();
    app.wait_for("id:folder-tree").unwrap();
    app.wait_until(
        "the remembered tree offset restores the deep rows",
        Duration::from_secs(2),
        |screen| text_is_inside_list(screen, "id:folder-tree", "Reveal 38"),
    )
    .expect("returning to Folders restores the offset");
}

/// The phantom-segment cleanup: the traversal's list focus dies with the
/// stage it focused. Into the list, switch stages, step — the ring enters
/// at the chrome (a cleared traversal) instead of walking the dead list.
#[test]
fn a_stage_switch_clears_the_list_focus() {
    let mut app = start_browse();
    app.wait_for("text:Neon One").expect("the flat list primed");
    open_properties(&mut app);

    for _ in 0..(11 + 1) {
        app.press_key("down").unwrap();
    }
    app.press_key("right").unwrap();
    app.press_key("right").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("id:inspector")
        .expect("Enter selected a track row in the list");

    app.press("id:nav-artists").unwrap();
    app.wait_for("label:Paper Lanterns")
        .expect("the artists stage mounted");

    // Space reads the cleanup: the phantom segment would select the dead
    // focus's row again; the cleared traversal hands Space to the transport.
    app.press_key("space").unwrap();
    app.wait_for("label:Pause")
        .expect("Space toggled playback, not a phantom row");
}

/// A laid-out box, as `(left, top, right, bottom)`.
type LayoutBox = (f32, f32, f32, f32);

/// The laid-out width and height alone: a control inside a scroll region can
/// move when the focus scrolls it into view, but a border that joins the box
/// changes the size itself.
fn size_of(bounds: LayoutBox) -> (f32, f32) {
    (bounds.2 - bounds.0, bounds.3 - bounds.1)
}

/// A rail tab's content-driven height at the preferred padding: top pad,
/// the unwrapped rotated label's layout width (its visual height), one-space
/// gap, icon, and bottom pad.
fn content_tab_height(app: &Headless, tab_id: &str, label: &str) -> f32 {
    let nodes = app.screen().layout_nodes();
    let tab = nodes
        .iter()
        .find(|node| node.test_id.as_deref() == Some(tab_id))
        .unwrap_or_else(|| panic!("`{tab_id}` is laid out"));
    let label_node = nodes
        .iter()
        .find(|node| {
            node.text
                .as_ref()
                .is_some_and(|text| text.text.text == label)
                && descends_from(&nodes, node, tab.id)
        })
        .unwrap_or_else(|| panic!("`{tab_id}` lays out its `{label}` label"));
    let text = label_node
        .text
        .as_ref()
        .expect("the label node carries text");
    assert!(
        text.text.no_wrap,
        "{label}: the rotated label must never wrap"
    );
    riff_gui_theme::tokens::TOOL_TAB_PAD_Y * 2.0
        + riff_gui_theme::tokens::ICON_INLINE
        + riff_gui_theme::tokens::TOOL_TAB_ICON_GAP
        + label_node.bounds.size.width.0
}

/// The laid-out boxes of a rail tab's glyph and its label square. Layout
/// boxes leave transforms aside, so their vertical order is the face's child
/// order: the glyph above the square on the right rail, below it on the left.
fn tab_glyph_and_label_box(app: &Headless, tab_id: &str, label: &str) -> (LayoutBox, LayoutBox) {
    let nodes = app.screen().layout_nodes();
    let tab = nodes
        .iter()
        .find(|node| node.test_id.as_deref() == Some(tab_id))
        .unwrap_or_else(|| panic!("`{tab_id}` is laid out"));
    let label_node = nodes
        .iter()
        .find(|node| {
            node.text
                .as_ref()
                .is_some_and(|text| text.text.text == label)
                && descends_from(&nodes, node, tab.id)
        })
        .unwrap_or_else(|| panic!("`{tab_id}` lays out its `{label}` label"));
    let slot = nodes
        .iter()
        .find(|node| node.parent == tab.id && descends_from(&nodes, label_node, node.id))
        .unwrap_or_else(|| panic!("`{tab_id}` wraps its label in a slot"));
    let glyph = nodes
        .iter()
        .find(|node| {
            matches!(node.kind, ViewKind::Canvas | ViewKind::Image)
                && descends_from(&nodes, node, tab.id)
        })
        .unwrap_or_else(|| panic!("`{tab_id}` lays out its glyph"));
    (bounds_of(app, glyph.id), bounds_of(app, slot.id))
}

fn descends_from(
    nodes: &[nsh_testing::LayoutNode],
    node: &nsh_testing::LayoutNode,
    ancestor: NodeId,
) -> bool {
    let mut parent = node.parent;
    loop {
        if parent == ancestor {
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

/// Presses `key` until `selector`'s top border is the expected ring colour,
/// and returns the node. The cycle covers every stop in screen order, so a
/// bounded loop is enough.
fn press_until_ring(
    app: &mut Headless,
    borders: &BorderMap,
    key: &str,
    selector: &str,
    expected: u32,
) -> NodeId {
    for _ in 0..300 {
        app.press_key(key).unwrap();
        let id = app.screen().id(selector).unwrap();
        if top_border(borders, id) == expected {
            return id;
        }
    }
    panic!("{key} never painted the focus ring on {selector}");
}

fn tab_until_ring(
    app: &mut Headless,
    borders: &BorderMap,
    selector: &str,
    expected: u32,
) -> NodeId {
    press_until_ring(app, borders, "tab", selector, expected)
}

fn shift_tab_until_ring(
    app: &mut Headless,
    borders: &BorderMap,
    selector: &str,
    expected: u32,
) -> NodeId {
    press_until_ring(app, borders, "shift+tab", selector, expected)
}

fn ring_probe() -> (Headless, BorderMap) {
    let mut app = Headless::start(browse_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:Neon One").unwrap();
    let borders = border_observer(&mut app);
    (app, borders)
}

/// Switch the running app to an appearance mode and return to the listing.
/// The caller's surface must be under the shell; the return waits only for
/// the listing both probes show.
fn choose_palette_mode(app: &mut Headless, mode: &str) {
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-page-appearance").unwrap();
    app.press("id:settings-page-appearance").unwrap();
    app.wait_for("id:settings-appearance").unwrap();
    app.press(mode).unwrap();
    app.press_key("escape").unwrap();
    app.wait_for("id:track-list").unwrap();
}

fn choose_palette(app: &mut Headless, mode: &str) {
    choose_palette_mode(app, mode);
    app.wait_for("text:Neon One").unwrap();
}

/// The native Tab ring: the palette token on a chrome control, a sidebar
/// row and a track row, in dark, light and high contrast, with the border
/// reserved at all times so focus moves nothing. The check reads the
/// rendered border through the mount batch (`ViewStyle.borders.colors`),
/// not a signal poke.
#[test]
fn tab_focus_paints_the_palette_ring_on_chrome_sidebar_and_rows() {
    let dark = riff_gui_theme::Palette::dark();
    let modes = [
        ("id:settings-appearance-dark", dark, true),
        (
            "id:settings-appearance-light",
            riff_gui_theme::Palette::light(),
            false,
        ),
        (
            "id:settings-appearance-dark-high-contrast",
            dark.high_contrast(),
            false,
        ),
    ];
    for (mode, palette, cursor_proof) in modes {
        let expected = ring_color(palette);

        if cursor_proof {
            // The cursor ring paints the same token; Tab surrenders it, so
            // only the platform's own ring can be left on the control.
            let (mut app, borders) = ring_probe();
            app.press_key("up").unwrap();
            app.press_key("up").unwrap();
            let last = app.screen().id("id:shortcuts-open").unwrap();
            assert_eq!(
                top_border(&borders, last),
                expected,
                "the arrow cursor rings the last chrome control"
            );
            app.press_key("tab").unwrap();
            assert_ne!(
                top_border(&borders, last),
                expected,
                "Tab clears the app cursor"
            );
        }

        // A fresh app per palette: the Tab cycle starts at the search field
        // from a resting focus, so the ring is reached without depending on
        // where an earlier pass left the platform focus.
        let (mut app, borders) = ring_probe();
        choose_palette(&mut app, mode);

        let search = app.screen().id("id:search").unwrap();
        let search_bounds = bounds_of(&app, search);
        assert_ne!(
            top_border(&borders, search),
            expected,
            "the search field rests without the native ring in {mode}"
        );
        let focused = tab_until_ring(&mut app, &borders, "id:search", expected);
        assert_eq!(
            bounds_of(&app, focused),
            search_bounds,
            "the search field keeps its geometry when the ring appears in {mode}"
        );

        // The question-mark control is the next Tab stop and paints the
        // same token; Settings is a left-rail tab now.
        let help = app.screen().id("id:shortcuts-open").unwrap();
        let help_bounds = bounds_of(&app, help);
        app.press_key("tab").unwrap();
        let focused = app.screen().id("id:shortcuts-open").unwrap();
        assert_eq!(
            top_border(&borders, focused),
            expected,
            "the shortcuts button's Tab ring paints in {mode}"
        );
        assert_eq!(
            bounds_of(&app, focused),
            help_bounds,
            "the shortcuts button keeps its geometry when the ring appears in {mode}"
        );

        assert_eq!(
            app.screen().count("id:settings-open").unwrap_or(0),
            0,
            "the title bar's Settings gear is gone in {mode}"
        );

        let nav = app.screen().id("id:nav-all-tracks").unwrap();
        let nav_bounds = bounds_of(&app, nav);
        let focused = tab_until_ring(&mut app, &borders, "id:nav-all-tracks", expected);
        assert_eq!(
            bounds_of(&app, focused),
            nav_bounds,
            "the sidebar row keeps its geometry when the ring appears in {mode}"
        );

        let row = app.screen().id("id:track-row >> nth=0").unwrap();
        let row_bounds = bounds_of(&app, row);
        let focused = tab_until_ring(&mut app, &borders, "id:track-row >> nth=0", expected);
        assert_eq!(
            bounds_of(&app, focused),
            row_bounds,
            "the track row keeps its geometry when the ring appears in {mode}"
        );
    }
}

/// An arrow step takes the platform's keyboard focus to the shell's
/// neutral anchor, so a Tab-focused control cannot press itself when Enter
/// arrives for the cursor's slot instead.
#[test]
fn an_arrow_step_leaves_native_focus_so_enter_owns_the_cursor() {
    let (mut app, borders) = ring_probe();
    tab_until_ring(
        &mut app,
        &borders,
        "id:nav-all-tracks",
        ring_color(riff_gui_theme::Palette::dark()),
    );

    // Eleven chrome slots, then the rail's first tab, Right into the pane
    // and Down: the arrow cursor lands on Artists while the stale native
    // focus is still All Tracks.
    for _ in 0..(11 + 1) {
        app.press_key("down").unwrap();
    }
    app.press_key("right").unwrap();
    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("label:Paper Lanterns")
        .expect("Enter activated the cursor's row, not the Tab-focused one");
}

/// The focus anchor is a real, labelled Tab stop, not an invisible point:
/// forward Tab reaches it and paints the reserved ring, and a backward cycle
/// reaches it too. The arrow hand-off above still owns its other job.
#[test]
fn the_focus_anchor_is_a_labelled_tab_stop_with_the_ring() {
    let expected = ring_color(riff_gui_theme::Palette::dark());
    // The shell probe's stage is empty, so its Tab cycle is short enough to
    // walk forward to the shell's last stop.
    let (mut app, borders) = shell_ring_probe();

    tab_until_ring(&mut app, &borders, "id:focus-anchor", expected);
    let anchor = app.screen().id("id:focus-anchor").unwrap();
    assert_eq!(
        top_border(&borders, anchor),
        expected,
        "Tab reaches the focus anchor and paints its ring"
    );

    // Leave the anchor forward, then walk the whole cycle backward: the
    // anchor is the last stop and must be reachable from the other side.
    app.press_key("tab").unwrap();
    assert_ne!(
        top_border(&borders, anchor),
        expected,
        "Tab moves on from the anchor"
    );
    shift_tab_until_ring(&mut app, &borders, "id:focus-anchor", expected);
}

/// The N7 read-cost probe behind the stage numbers: pure browse-read
/// timings at the fixture store's shape, no UI — what part of a stage
/// transition is the seam's reads. Run: `cargo test -p riff-tests
/// n7_read_cost_probe -- --ignored --nocapture`.
#[test]
#[ignore = "needs the synthetic 50k fixture store at RIFF_N3_STORE"]
fn n7_read_cost_probe() {
    use riff_backend::app::store::SortDirection;
    if std::env::var_os("RIFF_N3_STORE").is_none() {
        panic!("set RIFF_N3_STORE to the synthetic fixture store");
    }
    let store_path = riff_gui::store_path().expect("store path resolves");
    let (mut rt, _lifecycle) =
        riff_backend::composition::AppRuntime::spawn(&store_path).expect("fixture store");
    let views = &mut rt.session_views;
    let timed = |what: &str, run: &mut dyn FnMut()| {
        let t0 = std::time::Instant::now();
        run();
        println!("N7 READS {what}: {:?}", t0.elapsed());
    };
    timed("genres()", &mut || {
        let _ = views.genres();
    });
    timed("artist_count(asc)", &mut || {
        let _ = views.artist_count(SortDirection::Ascending);
    });
    timed("artist_row x100 (all artists, ascending)", &mut || {
        for at in 0..100 {
            let _ = views.artist_row(SortDirection::Ascending, at);
        }
    });
    timed("artist_albums(first artist)", &mut || {
        let artist = views.artist_row(SortDirection::Ascending, 0).unwrap();
        let _ = views.artist_albums(&artist.name);
    });
    timed("album_tracks(first album)", &mut || {
        let artist = views.artist_row(SortDirection::Ascending, 0).unwrap();
        let albums = views.artist_albums(&artist.name);
        let album = albums.first().unwrap();
        let _ = views.album_tracks(&album.artist, &album.title);
    });
    timed("track_count(flat)", &mut || {
        let _ = views.track_count("", riff_backend::app::state::TrackSort::NumberAsc);
    });
    timed("hit_artist_count(query)", &mut || {
        let _ = views.hit_artist_count("amber");
    });
    timed("hit_artist_row x5", &mut || {
        for at in 0..5 {
            let _ = views.hit_artist_row("amber", at);
        }
    });
    let folder = std::path::Path::new("/nonexistent-folder-probe");
    timed("folder_has_audio + children (cold miss)", &mut || {
        let _ = views.folder_has_audio(folder);
        let _ = views.folder_children(folder);
    });
}

/// The N7 stage drive: the browse stages walked over the REAL fixture store
/// through the real shell, each transition timed — the stage table's step
/// cost, the N6 drive's protocol. Run: `cargo test -p riff-tests
/// n7_stage_drive -- --ignored --nocapture`.
#[test]
#[ignore = "needs the synthetic 50k fixture store at RIFF_N3_STORE"]
fn n7_stage_drive_over_the_fixture_store() {
    if std::env::var_os("RIFF_N3_STORE").is_none() {
        panic!("set RIFF_N3_STORE to the synthetic fixture store");
    }
    let mut config = EngineConfig::new(crate::windowed_root::<DriveApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("label:All Tracks")
        .expect("the library primed");

    let timed_stage = |what: &str, run: &mut dyn FnMut()| {
        let t0 = std::time::Instant::now();
        run();
        println!("N7 DRIVE {what}: {:?}", t0.elapsed());
    };

    // Artists root: the transition plus the rows' build — the wait reads a
    // ROW, not the list (the stage mounts before the pump's build lands).
    timed_stage("nav-artists -> artists root (100 artists)", &mut || {
        app.press("id:nav-artists").unwrap();
        app.wait_for("id:column-artists >> id:entity-row").unwrap();
    });
    // Drill into the first artist; the fixture's 100 artists each hold 5
    // albums.
    timed_stage("artist press -> albums stage", &mut || {
        app.press("id:column-artists >> id:entity-row >> nth=0")
            .unwrap();
        app.wait_for("id:column-artist-albums >> id:entity-row")
            .unwrap();
    });
    timed_stage("album press -> tracks stage", &mut || {
        app.press("id:column-artist-albums >> id:entity-row >> nth=0")
            .unwrap();
        app.wait_for("id:column-tracks >> id:row-title").unwrap();
    });
    timed_stage("nav-all-tracks -> flat stage", &mut || {
        app.press("id:nav-all-tracks").unwrap();
        app.wait_for("id:track-list").unwrap();
    });
    timed_stage("nav-albums -> albums root (500 albums)", &mut || {
        app.press("id:nav-albums").unwrap();
        app.wait_for("id:column-albums >> id:entity-row").unwrap();
    });
    timed_stage("nav-genres -> genres root (10 genres)", &mut || {
        app.press("id:nav-genres").unwrap();
        app.wait_for("id:column-genres >> id:entity-row").unwrap();
    });
    timed_stage("nav-folders -> folders stage (no roots)", &mut || {
        app.press("id:nav-folders").unwrap();
        app.wait_for("text:No folders yet").unwrap();
    });
    // The warm re-entry: the projection's caches hold the first build's
    // reads, so the same stage costs its machinery alone.
    timed_stage("nav-artists again (warm)", &mut || {
        app.press("id:nav-artists").unwrap();
        app.wait_for("id:column-artists >> id:entity-row").unwrap();
    });
}

// --- The N8/N9 surfaces ------------------------------------------------------

#[test]
fn the_queue_toggle_opens_and_closes_the_up_next_panel() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    app.press("id:queue-toggle").unwrap();
    app.wait_for("id:queue-panel").unwrap();
    app.wait_for("text:Queue is empty").unwrap();
    // An empty queue has nothing to clear, so the header carries no Clear
    // control; the empty copy is the whole story (F14).
    assert_eq!(
        app.screen().count("id:queue-clear").unwrap(),
        0,
        "an empty queue hides the Clear control"
    );
    app.press("id:queue-toggle").unwrap();
    app.wait_for_gone("id:queue-panel", Duration::from_secs(2))
        .unwrap();
    app.press("id:queue-toggle").unwrap();
    app.wait_for("id:queue-panel").unwrap();
    assert_eq!(
        app.screen().count("id:queue-clear").unwrap(),
        0,
        "reopening the empty queue still hides the Clear control"
    );
    assert_eq!(
        app.screen().count("id:queue-clear-confirm").unwrap(),
        0,
        "reopening starts with no confirmation band"
    );
    app.press("id:queue-toggle").unwrap();
    app.wait_for_gone("id:queue-panel", Duration::from_secs(2))
        .unwrap();
}

/// An empty queue shows no Clear control (nothing to act on; the empty copy
/// already explains it), while a queue with a current track and upcoming
/// rows keeps it (F14).
#[test]
fn the_empty_queue_hides_the_clear_control() {
    let mut empty = Headless::start(list_desktop()).unwrap();
    empty.wait_for("id:player-bar").unwrap();
    empty.press("id:queue-toggle").unwrap();
    empty.wait_for("id:queue-panel").unwrap();
    empty.wait_for("text:Queue is empty").unwrap();
    assert_eq!(
        empty.screen().count("id:queue-clear").unwrap(),
        0,
        "an empty queue has nothing to clear"
    );

    let mut filled = Headless::start(queue_desktop()).unwrap();
    filled.wait_for("id:track-list").unwrap();
    filled
        .wait_for(
            "text:/queue-keys state=Playing shuffle=false current=/music/probe/000.wav upnext=7/",
        )
        .expect("the queue projection primed its current and upcoming window");
    filled.press("id:queue-toggle").unwrap();
    filled.wait_for("id:queue-panel").unwrap();
    filled.wait_for("id:queue-current").unwrap();
    assert_eq!(
        filled.screen().count("id:queue-clear").unwrap(),
        1,
        "a queue with content keeps its Clear control"
    );
}

#[test]
fn the_now_playing_toggle_switches_the_stage_and_close_returns() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();

    app.press("id:now-playing-toggle").unwrap();
    app.wait_for("id:now-playing").unwrap();
    app.wait_for("text:Nothing playing").unwrap();
    app.press("id:now-playing-close").unwrap();
    app.wait_for("id:track-list").unwrap();
}

#[test]
fn a_double_press_plays_the_row() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();

    app.press("id:track-row >> nth=0").unwrap();
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("label:Pause")
        .expect("the second press starts the row's track");
}

// --- The keyboard actions (ticket 02) ---------------------------------------

fn actions_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<ActionsProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

/// The actions probe with the mount-batch border observer attached.
fn actions_ring_probe() -> (Headless, BorderMap) {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    let borders = border_observer(&mut app);
    (app, borders)
}

/// Opens Now Playing from the keyboard: the chrome cursor's second slot is
/// the player bar's now-playing zone.
fn open_now_playing_from_the_keyboard(app: &mut Headless) {
    step_to_chrome(app, 1);
    app.press_key("enter").unwrap();
    app.wait_for("id:now-playing").unwrap();
}

/// Steps the traversal from nothing onto the `index`-th available chrome slot
/// (0 = Search): the first Down enters Search, each further one advances.
fn step_to_chrome(app: &mut Headless, index: usize) {
    for _ in 0..=index {
        app.press_key("down").unwrap();
    }
}

/// Steps from nothing through the eleven chrome slots, the left rail's
/// first tab and the pane's first row into the flat stage, then down to
/// `row`.
fn focus_flat_row(app: &mut Headless, row: usize) {
    for _ in 0..(11 + 1) {
        app.press_key("down").unwrap();
    }
    app.press_key("right").unwrap();
    app.press_key("right").unwrap();
    for _ in 0..row {
        app.press_key("down").unwrap();
    }
}

fn queue_label(app: &Headless, title: &str) -> NodeId {
    app.screen()
        .id(&format!("label:{title}"))
        .unwrap_or_else(|error| panic!("`{title}` has a queue row: {error}"))
}

#[test]
fn enter_on_the_search_slot_focuses_the_field() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    step_to_chrome(&mut app, 0);
    app.press_key("enter").unwrap();

    let search = app.screen().id("id:search").unwrap();
    assert!(
        app.screen()
            .commands()
            .iter()
            .any(|(id, command)| *id == search && *command == Command::Focus),
        "Enter on the Search slot asks the field for the platform focus"
    );
}

#[test]
fn enter_on_the_now_playing_zone_toggles_the_view() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    step_to_chrome(&mut app, 1);
    app.press_key("enter").unwrap();
    app.wait_for("id:now-playing")
        .expect("Enter on the now-playing zone opens it");
    app.press_key("enter").unwrap();
    app.wait_for("id:track-list")
        .expect("Enter again closes it");
}

#[test]
fn enter_on_the_expand_slot_toggles_the_view() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    step_to_chrome(&mut app, 9);
    app.press_key("enter").unwrap();
    app.wait_for("id:now-playing")
        .expect("Enter on Expand opens Now Playing");
    app.press_key("enter").unwrap();
    app.wait_for("id:track-list")
        .expect("Enter again closes it");
}

#[test]
fn enter_on_previous_steps_the_queue_back() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("text:/queue 1 of 3/").unwrap();

    step_to_chrome(&mut app, 2);
    app.press_key("enter").unwrap();
    app.wait_for("text:/queue 0 of 3/")
        .expect("Enter on Previous plays the queue's previous track");
}

#[test]
fn enter_on_play_pauses_and_resumes_the_session() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("text:/state=Playing/").unwrap();

    step_to_chrome(&mut app, 3);
    app.press_key("enter").unwrap();
    app.wait_for("text:/state=Paused/")
        .expect("Enter on Play pauses a playing session");
    app.press_key("enter").unwrap();
    app.wait_for("text:/state=Playing/")
        .expect("Enter again resumes it");
}

/// A stopped session with no queue can only start a fresh one, so the
/// primary button names that fact instead of promising a plain play.
#[test]
fn the_empty_sessions_play_button_says_shuffle_play() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("text:Probe 000").unwrap();
    app.wait_for("label:Shuffle play")
        .expect("the empty session's Play label names the random start");
    app.press("id:transport-play").unwrap();
    app.wait_for("label:Pause")
        .expect("the random start turns the button into Pause");
}

/// Play on a stopped session restarts the queue's current track instead of
/// throwing the parked queue away for a random pick. The mock applier
/// replaces the queue on Play, so the observable fact here is the track the
/// fresh play starts: the one the queue held, not the library's first row.
#[test]
fn play_on_a_stopped_queue_restarts_its_current_track() {
    let mut app = Headless::start(queue_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:/queue-keys state=Playing shuffle=false current=/music/probe/000.wav/")
        .unwrap();

    step_to_chrome(&mut app, 4);
    app.press_key("enter").unwrap();
    app.wait_for("text:/current=/music/probe/001.wav/").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:/current=/music/probe/002.wav/").unwrap();

    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-page-advanced").unwrap();
    app.press("id:settings-page-advanced").unwrap();
    app.wait_for("id:settings-advanced").unwrap();
    app.press("id:settings-advanced-mode-toggle").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("id:transport-stop")
        .expect("Advanced mode draws the Stop control");
    app.press("id:transport-stop").unwrap();
    app.wait_for("text:/queue-keys state=Stopped/")
        .expect("Stop parks the queue");

    app.press("id:transport-play").unwrap();
    app.wait_for("text:/queue-keys state=Playing shuffle=false current=/music/probe/002.wav/")
        .expect("Play restarts the queue's current track, not a random one");
}

#[test]
fn enter_on_next_steps_the_queue_forward() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("text:/queue 1 of 3/").unwrap();

    step_to_chrome(&mut app, 4);
    app.press_key("enter").unwrap();
    app.wait_for("text:/queue 2 of 3/")
        .expect("Enter on Next plays the queue's next track");
}

#[test]
fn enter_on_stop_stops_in_advanced_mode() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-page-advanced").unwrap();
    app.press("id:settings-page-advanced").unwrap();
    app.wait_for("id:settings-advanced").unwrap();
    app.press("id:settings-advanced-mode-toggle").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("id:transport-stop")
        .expect("Advanced mode draws the Stop control");

    step_to_chrome(&mut app, 5);
    app.press_key("enter").unwrap();
    app.wait_for("text:/state=Stopped/")
        .expect("Enter on Stop stops the session");
}

#[test]
fn enter_on_the_session_toggles_flips_their_flags() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("text:/state=Playing/").unwrap();

    step_to_chrome(&mut app, 5);
    app.press_key("enter").unwrap();
    app.wait_for("text:/shuffle=true/")
        .expect("Enter on Shuffle toggles the queue's shuffle");

    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:/repeat=All/")
        .expect("Enter on Repeat cycles the mode");

    app.press_key("down").unwrap();
    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:/muted=true/")
        .expect("Enter on Mute toggles the session's mute");
    app.wait_for("text:/state=Playing/")
        .expect("the toggles never fall through to playback");
}

#[test]
fn enter_on_the_queue_slot_opens_up_next_and_escape_returns_to_it() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    step_to_chrome(&mut app, 7);
    app.press_key("enter").unwrap();
    app.wait_for("id:queue-panel")
        .expect("Enter on the queue toggle opens Up Next");

    // The keyboard open lands the cursor on the pinned row, so a second
    // Enter is the row's inert activation — not the toggle.
    app.press_key("enter").unwrap();
    app.wait_for("id:queue-panel")
        .expect("Enter on the pinned row leaves the panel open");

    app.press_key("escape").unwrap();
    app.wait_for_gone("id:queue-panel", Duration::from_secs(2))
        .expect("Escape closes it and returns the cursor to the toggle");
    app.press_key("enter").unwrap();
    app.wait_for("id:queue-panel")
        .expect("Enter on the toggle it returned to reopens Up Next");
}

#[test]
fn enter_on_the_settings_rail_tab_opens_settings_on_its_first_page() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    for _ in 0..(11 + 1) {
        app.press_key("down").unwrap();
    }
    for _ in 0..5 {
        app.press_key("down").unwrap();
    }
    app.press_key("enter").unwrap();
    app.wait_for("id:settings")
        .expect("Enter on the Settings rail tab opens Settings");
    app.wait_for("id:settings-pane").unwrap();
    assert!(
        app.screen().selected("id:rail-tab-settings").unwrap(),
        "the Settings tab is selected"
    );
}

#[test]
fn space_with_no_cursor_toggles_playback_and_a_chrome_slot_activates_instead() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("text:/state=Playing/").unwrap();

    app.press_key("space").unwrap();
    app.wait_for("text:/state=Paused/")
        .expect("Space with no cursor keeps the global play/pause");
    app.press_key("space").unwrap();
    app.wait_for("text:/state=Playing/").unwrap();

    step_to_chrome(&mut app, 8);
    app.press_key("space").unwrap();
    app.wait_for("text:/muted=true/")
        .expect("Space on the Mute slot activates the control");
    app.wait_for("text:/state=Playing/")
        .expect("Space on a chrome slot never falls through to playback");
}

#[test]
fn the_activation_skips_stop_outside_advanced_and_queue_on_now_playing() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("text:/state=Playing/").unwrap();
    assert_eq!(app.screen().count("id:transport-stop").unwrap(), 0);

    // The sixth step of the chrome with Stop absent is Shuffle, not Stop.
    step_to_chrome(&mut app, 5);
    app.press_key("enter").unwrap();
    app.wait_for("text:/shuffle=true/")
        .expect("the skipped Stop's step lands on Shuffle");
    app.wait_for("text:/state=Playing/")
        .expect("no Stop activation happened outside Advanced");

    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:now-playing-toggle").unwrap();
    app.wait_for("id:now-playing").unwrap();
    assert_eq!(app.screen().count("id:queue-toggle").unwrap(), 0);

    // With the Queue slot absent, the eighth step is Mute, not the queue.
    step_to_chrome(&mut app, 7);
    app.press_key("enter").unwrap();
    app.wait_for("text:/muted=true/")
        .expect("the skipped Queue's step lands on Mute");
    assert_eq!(app.screen().count("id:queue-panel").unwrap(), 0);
}

#[test]
fn transport_shortcuts_skip_and_seek_from_a_focused_row() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("text:/state=Playing/").unwrap();
    focus_flat_row(&mut app, 0);

    app.press_key("ctrl+right").unwrap();
    app.wait_for("text:/queue 2 of 3/")
        .expect("Ctrl+Right skips to the next track");
    app.press_key("ctrl+left").unwrap();
    app.wait_for("text:/queue 1 of 3/")
        .expect("Ctrl+Left returns to the previous track");

    app.press_key("shift+right").unwrap();
    app.wait_for("text:/position=15.0/")
        .expect("Shift+Right seeks five seconds forward");
    app.press_key("shift+left").unwrap();
    app.wait_for("text:/position=10.0/")
        .expect("Shift+Left seeks five seconds back");
    app.wait_for("text:/state=Playing/")
        .expect("seeking does not change the playback state");
}

#[test]
fn seek_shortcuts_clamp_and_do_nothing_without_a_duration() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("text:/position=10.0/").unwrap();

    app.press("id:set-position-end").unwrap();
    app.wait_for("text:/position=178.0/").unwrap();
    app.press_key("shift+right").unwrap();
    app.wait_for("text:/position=180.0/")
        .expect("the seek clamps to the track's end");

    app.press("id:clear-duration").unwrap();
    app.wait_for("text:--:--")
        .expect("the pump applies the cleared duration");
    app.press_key("shift+right").unwrap();
    app.press_key("m").unwrap();
    app.wait_for("text:/muted=true/")
        .expect("M still mutates the session after the seek is ignored");
    app.wait_for("text:/position=180.0/")
        .expect("without a duration the seek shortcut sends nothing");
}

#[test]
fn transport_shortcuts_nudge_volume_and_toggle_mute() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("text:/volume=0.50/").unwrap();

    app.press_key("ctrl+up").unwrap();
    app.wait_for("text:/volume=0.55/")
        .expect("Ctrl+Up raises the volume by 0.05");
    app.press_key("ctrl+down").unwrap();
    app.wait_for("text:/volume=0.50/")
        .expect("Ctrl+Down lowers it by 0.05");

    for _ in 0..20 {
        app.press_key("ctrl+up").unwrap();
    }
    app.wait_for("text:/volume=1.00/")
        .expect("the volume clamps at 1");
    for _ in 0..25 {
        app.press_key("ctrl+down").unwrap();
    }
    app.wait_for("text:/volume=0.00/")
        .expect("the volume clamps at 0");

    app.press_key("m").unwrap();
    app.wait_for("text:/muted=true/")
        .expect("M mutes the session");
    app.press_key("m").unwrap();
    app.wait_for("text:/muted=false/")
        .expect("M unmutes it again");
}

#[test]
fn ctrl_enter_plays_the_focused_flat_row_without_selecting() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:Probe 000").unwrap();

    focus_flat_row(&mut app, 1);
    app.press_key("ctrl+enter").unwrap();
    app.wait_for("label:Pause")
        .expect("Ctrl+Enter starts the focused row's track");

    app.press("id:queue-toggle").unwrap();
    app.wait_for("label:Probe 001")
        .expect("the queue holds the focused row, not its neighbour");
    assert_eq!(
        app.screen().count("id:inspector").unwrap(),
        0,
        "play leaves the selection alone"
    );
}

#[test]
fn shift_enter_plays_the_focused_flat_row_next() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);
    app.press("id:track-row >> nth=0").unwrap();
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("label:Pause").unwrap();

    // An existing upcoming track: the keyboard insert must land before it.
    app.right_click("id:track-row >> nth=2").unwrap();
    app.choose_menu_item("Add to Queue").unwrap();
    app.wait_for_gone("label:Add to Queue", Duration::from_secs(2))
        .unwrap();

    focus_flat_row(&mut app, 1);
    app.press_key("shift+enter").unwrap();

    app.press("id:queue-toggle").unwrap();
    app.wait_for("id:queue-row >> nth=1")
        .expect("the insert leaves two upcoming rows");
    assert_eq!(
        app.screen().count("id:queue-row").unwrap(),
        2,
        "Shift+Enter inserts the focused row ahead of the queued one"
    );
    let inserted = bounds_of(&app, queue_label(&app, "Probe 001"));
    let existing = bounds_of(&app, queue_label(&app, "Probe 002"));
    assert!(
        inserted.1 < existing.1,
        "Shift+Enter queues the row to play next, above the track already queued"
    );
    app.wait_for("id:inspector >> text:Probe 002")
        .expect("the keyboard verb leaves the pointer's selection alone");
}

#[test]
fn ctrl_shift_enter_adds_the_focused_flat_row_to_the_queue() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);
    app.press("id:track-row >> nth=0").unwrap();
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("label:Pause").unwrap();

    app.right_click("id:track-row >> nth=2").unwrap();
    app.choose_menu_item("Add to Queue").unwrap();
    app.wait_for_gone("label:Add to Queue", Duration::from_secs(2))
        .unwrap();

    focus_flat_row(&mut app, 1);
    app.press_key("ctrl+shift+enter").unwrap();

    app.press("id:queue-toggle").unwrap();
    app.wait_for("id:queue-row >> nth=1")
        .expect("the append leaves two upcoming rows");
    assert_eq!(
        app.screen().count("id:queue-row").unwrap(),
        2,
        "Ctrl+Shift+Enter appends the focused row behind the queued one"
    );
    let appended = bounds_of(&app, queue_label(&app, "Probe 001"));
    let existing = bounds_of(&app, queue_label(&app, "Probe 002"));
    assert!(
        appended.1 > existing.1,
        "Add to Queue appends after the track already queued"
    );
    app.wait_for("id:inspector >> text:Probe 002")
        .expect("the keyboard verb leaves the pointer's selection alone");
}

#[test]
fn shift_f10_opens_the_focused_flat_rows_context_menu() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);

    focus_flat_row(&mut app, 1);
    app.press_key("shift+f10").unwrap();
    let menu = app.menu().expect("Shift+F10 opens the focused row's menu");
    let labels: Vec<&str> = menu.iter().map(|entry| entry.label.as_str()).collect();
    for expected in ["Play", "Play Next", "Add to Queue", "Edit Tags"] {
        assert!(
            labels.contains(&expected),
            "the row menu carries `{expected}`, got {labels:?}"
        );
    }
    app.wait_for("id:inspector >> text:Probe 001")
        .expect("opening the row menu selects the focused row first");

    app.choose_menu_item("Play Next").unwrap();
    app.press("id:queue-toggle").unwrap();
    app.wait_for("id:queue-panel >> label:Probe 001")
        .expect("the queued row is the focused one");
}

#[test]
fn space_on_a_focused_flat_row_selects_it_and_does_not_play() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);

    focus_flat_row(&mut app, 1);
    app.press_key("space").unwrap();
    app.wait_for("id:inspector")
        .expect("Space on a focused row selects it");
    app.wait_for("id:inspector >> text:Probe 001")
        .expect("the selected row is the focused one");
    assert_eq!(
        app.screen().count("label:Pause").unwrap(),
        0,
        "Space on a row must not fall through to playback"
    );
}

// --- The keyboard-navigation list probe (ticket 04) -------------------------

/// The playlist probe's rows: enough tracks to fill more than one viewport,
/// so a reveal has somewhere to scroll, with one dangling entry in the
/// middle to prove the reorder/removal verbs a missing row keeps.
const LIST_ROWS: usize = 30;
/// The playlist position of the entry the store cannot resolve.
const MISSING_AT: usize = 6;

fn probe_playlist_id() -> PlaylistId {
    PlaylistId("probe-list".to_owned())
}

fn probe_custom_id() -> PlaylistId {
    PlaylistId("probe-picks".to_owned())
}

fn list_track(index: usize) -> Track {
    // The store's validity rule checks that the file exists, so the probe's
    // tracks point at the test binary itself while keeping unique ids: the
    // header's whole-list Play takes the valid verdicts.
    let existing = std::env::current_exe().expect("the test binary exists");
    let mut track = crate::test_utils::create_test_track_with_metadata(
        &format!("/music/list/{index:03}.wav"),
        existing.to_str().unwrap_or_default(),
        "List Artist",
        &format!("List {index:03}"),
        "List Album",
    );
    track.metadata.track_number = u32::try_from(index + 1).ok();
    track
}

fn list_tracks() -> Vec<Track> {
    (0..LIST_ROWS).map(list_track).collect()
}

/// The playlist's entries: every known track in order, with one id the store
/// cannot resolve inserted at [`MISSING_AT`].
fn playlist_entries(tracks: &[Track]) -> Vec<TrackId> {
    let mut ids: Vec<TrackId> = tracks.iter().map(|track| track.id.clone()).collect();
    ids.insert(MISSING_AT, TrackId("/music/list/missing.wav".to_owned()));
    ids
}

/// A track id's short name — the file stem the readouts compare.
fn short_id(id: &str) -> String {
    id.rsplit('/')
        .next()
        .unwrap_or(id)
        .trim_end_matches(".wav")
        .to_owned()
}

/// The playlist probe: the mock runtime with a mutating playlist store
/// (`FlowPlaylists`) seeded with [`LIST_ROWS`] resolved tracks and one
/// dangling entry, plus a built-in smart list and a saved custom list over
/// the same rows. Readouts expose the store's order and the playback view.
#[component]
pub(crate) fn PlaylistProbeApp() -> impl IntoElement {
    let tracks = list_tracks();
    let library_ids: Vec<TrackId> = tracks.iter().map(|track| track.id.clone()).collect();
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), library_ids);

    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

    let settings_store = MockSettingsStore::default();
    let library = Arc::new(Mutex::new(
        riff_backend::app::state::LibrarySession::default(),
    ));
    let preferences = Preferences::hydrate(
        &playback,
        &library,
        &settings_store,
        &ChannelTransport::new(unbounded().0),
    );

    let library_map: HashMap<TrackId, Track> = tracks
        .iter()
        .map(|track| (track.id.clone(), track.clone()))
        .collect();
    let mut playlist = Playlist::new(probe_playlist_id(), "Probe Mix".to_owned());
    playlist.tracks = playlist_entries(&tracks);
    let playlists = FlowPlaylists::seeded(vec![playlist], tracks.clone());
    let views = SessionViews::new(
        Box::new(MockLibraryQueryStore {
            library: library_map,
            flat: tracks.clone(),
            smart: tracks.clone(),
            smart_list_counts: vec![(SmartPlaylistKind::Favorites, LIST_ROWS)],
            custom_smart_playlists: vec![CustomSmartPlaylist::new(
                probe_custom_id(),
                "Probe Picks".to_owned(),
                std::time::SystemTime::UNIX_EPOCH,
            )],
            smart_playlist_trees: [(probe_custom_id(), crate::nsh_flow_tests::probe_smart_tree())]
                .into_iter()
                .collect(),
            custom_page: tracks.clone(),
            library_counts: riff_persistence::store::LibraryCounts {
                tracks: LIST_ROWS,
                artists: 1,
                albums: 1,
                genres: 1,
            },
            ..MockLibraryQueryStore::default()
        }),
        Box::new(playlists.clone()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );

    let tag_edits = FakeTagEdits::new();
    let tag_requests = tag_edits.clone();
    let runtime = mock_runtime(MockRuntime {
        playback,
        library,
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        settings: Box::new(settings_store),
        playlists: Box::new(playlists.clone()),
        session_views: views,
        tag_edits: Box::new(tag_edits),
        ..Default::default()
    });

    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());
    let store_line = signal(String::new());
    let store_out = store_line;
    let store_read = playlists;
    let store_id = probe_playlist_id();
    let tag_line = signal(String::new());
    let tag_out = tag_line;
    let playback_line = move || {
        let view = state.playback.get();
        let current = view
            .current
            .as_ref()
            .map_or_else(|| "-".to_owned(), |track| short_id(&track.id.0));
        format!("playback {current} {}", view.queue_len)
    };

    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_shell::install(
            model,
            riff_gui::composition::surfaces(),
        ))
        .child(text(playback_line).test_id("playback-view"))
        .child(text(move || store_out.get()).test_id("store-view"))
        .child(
            view()
                .flex_row()
                .child(
                    button()
                        .test_id("read-store")
                        .on_press(move || {
                            let line = store_read
                                .tracks_of(&store_id)
                                .iter()
                                .map(|id| short_id(&id.0))
                                .collect::<Vec<_>>()
                                .join(",");
                            store_line.set(format!("store {line}"));
                        })
                        .child(text("read store")),
                )
                .child(
                    button()
                        .test_id("read-tag-requests")
                        .on_press(move || {
                            tag_line.set(format!("tag requests {}", tag_requests.requests().len()));
                        })
                        .child(text("read tag requests")),
                )
                .child(text(move || tag_out.get()).test_id("tag-requests-view")),
        )
}

fn playlist_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<PlaylistProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

/// A fresh playlist probe with the mount-batch border observer attached.
fn playlist_probe() -> (Headless, BorderMap) {
    let mut app = Headless::start(playlist_desktop()).unwrap();
    app.wait_for("id:left-rail").unwrap();
    app.press("id:rail-tab-playlists").unwrap();
    app.wait_for("id:playlists-pane").unwrap();
    app.wait_for("label:Probe Mix")
        .expect("the playlist row primed the pane");
    app.wait_for("id:nav-list-probe-list >> text:31")
        .expect("the playlist row carries its entry count at the right");
    let borders = border_observer(&mut app);
    (app, borders)
}

/// Switch the active pane to Smart Lists on a probe that started elsewhere.
fn open_smart_lists_pane(app: &mut Headless) {
    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
}

fn open_playlist(app: &mut Headless) {
    app.press("id:nav-list-probe-list").unwrap();
    app.wait_for("id:playlist-list")
        .expect("the pressed playlist row opens its stage");
}

/// Steps from nothing to the playlist's single stage column and down to
/// `row`: Escape closes an open inspector, the next Escape surrenders any
/// cursor without handing the keyboard to the search field (Tab's first
/// stop), the chrome slots and the rail's first tab lead to the rail,
/// Right enters the pane's first row, Right the stage's column at row 0,
/// and Down walks to the wanted entry.
fn focus_list_row(app: &mut Headless, row: usize) {
    app.press_key("escape").unwrap();
    app.press_key("escape").unwrap();
    for _ in 0..(11 + 1) {
        app.press_key("down").unwrap();
    }
    app.press_key("right").unwrap();
    app.press_key("right").unwrap();
    for _ in 0..row {
        app.press_key("down").unwrap();
    }
}

fn read_store(app: &mut Headless) {
    app.press("id:read-store").unwrap();
}

/// Waits for a row's selected band: the row's own fill, whether or not the
/// inspector is open beside it.
fn wait_for_selection(app: &mut Headless, selector: &str) {
    app.wait_until(
        "the row paints its selected band",
        Duration::from_secs(2),
        |screen| {
            screen
                .view_style(selector)
                .ok()
                .flatten()
                .is_some_and(|style| style.background_color.is_some())
        },
    )
    .unwrap_or_else(|error| panic!("`{selector}` paints the selection: {error}"));
}

/// Whether the dangling entry's row has moved below the sixth track's row —
/// the visible fact that the pump applied an Alt+Down that swapped the two.
fn missing_below_six(screen: &nsh_testing::Screen) -> bool {
    let nodes = screen.layout_nodes();
    let missing = nodes
        .iter()
        .find(|node| node.test_id.as_deref() == Some("playlist-missing"));
    let six = nodes.iter().find(|node| {
        node.text
            .as_ref()
            .is_some_and(|text| text.text.text == "List 006")
    });
    match (missing, six) {
        (Some(missing), Some(six)) => missing.bounds.origin.y.0 > six.bounds.origin.y.0,
        _ => false,
    }
}

/// Waits for the pump to repaint the playlist listing after a reorder or a
/// removal, so the next verb resolves the fresh row rather than the one the
/// store has already moved.
fn wait_for_row_title(app: &mut Headless, row: usize, title: &str) {
    let selector = format!("id:playlist-list >> id:row-title >> nth={row}");
    app.wait_until(
        "the playlist rows repaint",
        Duration::from_secs(3),
        |screen| id_text(screen, &selector).unwrap_or_default() == title,
    )
    .unwrap_or_else(|error| panic!("row {row} became `{title}`: {error}"));
}

fn text_is_inside_list(screen: &nsh_testing::Screen, list_selector: &str, needle: &str) -> bool {
    let Ok(list_id) = screen.id(list_selector) else {
        return false;
    };
    let nodes = screen.layout_nodes();
    let Some(list) = nodes.iter().find(|node| node.id == list_id) else {
        return false;
    };
    let Some(text) = nodes.iter().find(|node| {
        node.text
            .as_ref()
            .is_some_and(|text| text.text.text == needle)
    }) else {
        return false;
    };
    list.bounds.intersects(&text.bounds)
}

fn assert_text_inside_list(app: &Headless, list_selector: &str, needle: &str) {
    assert!(
        text_is_inside_list(app.screen(), list_selector, needle),
        "`{needle}` sits inside the list viewport"
    );
}

#[test]
fn playlist_rows_join_the_cursor_and_paint_the_ring() {
    let (mut app, borders) = playlist_probe();
    open_playlist(&mut app);
    let expected = ring_color(riff_gui_theme::Palette::dark());

    focus_list_row(&mut app, 0);
    let first = app
        .screen()
        .id("id:playlist-list >> id:track-row >> nth=0")
        .unwrap();
    assert_eq!(
        top_border(&borders, first),
        expected,
        "the cursor rings the focused playlist entry"
    );

    focus_list_row(&mut app, MISSING_AT);
    let missing = app.screen().id("id:playlist-missing").unwrap();
    assert_eq!(
        top_border(&borders, missing),
        expected,
        "a dangling entry is cursor-addressable too"
    );
}

#[test]
fn playlist_rows_reveal_the_focused_entry() {
    let (mut app, _) = playlist_probe();
    open_playlist(&mut app);

    focus_list_row(&mut app, 0);
    for _ in 0..27 {
        app.press_key("down").unwrap();
    }
    app.wait_for("text:List 026")
        .expect("the reveal mounts the row the cursor stepped onto");
    assert_text_inside_list(&app, "id:playlist-list", "List 026");
}

#[test]
fn playlist_row_verbs_select_play_next_queue_and_open_the_menu() {
    let (mut app, _) = playlist_probe();
    open_playlist(&mut app);

    focus_list_row(&mut app, 1);
    app.press_key("ctrl+enter").unwrap();
    app.wait_for("text:playback 001 1")
        .expect("Ctrl+Enter plays the focused entry");

    focus_list_row(&mut app, 2);
    app.press_key("shift+enter").unwrap();
    app.wait_for("text:playback 001 2")
        .expect("Shift+Enter queues the focused entry next");

    focus_list_row(&mut app, 3);
    app.press_key("ctrl+shift+enter").unwrap();
    app.wait_for("text:playback 001 3")
        .expect("Ctrl+Shift+Enter appends the focused entry");

    focus_list_row(&mut app, 4);
    app.press_key("enter").unwrap();
    wait_for_selection(&mut app, "id:playlist-list >> id:track-row >> nth=4");

    focus_list_row(&mut app, 5);
    app.press_key("space").unwrap();
    wait_for_selection(&mut app, "id:playlist-list >> id:track-row >> nth=5");
    assert_eq!(
        app.screen().count("text:playback 001 3").unwrap(),
        1,
        "Space on a row must not fall through to playback"
    );

    focus_list_row(&mut app, 1);
    app.press_key("shift+f10").unwrap();
    let menu = app
        .menu()
        .expect("Shift+F10 opens the focused entry's menu");
    let labels: Vec<&str> = menu.iter().map(|entry| entry.label.as_str()).collect();
    for expected in [
        "Play",
        "Play Next",
        "Add to Queue",
        "Move Up",
        "Move Down",
        "Remove from Playlist",
    ] {
        assert!(
            labels.contains(&expected),
            "the entry menu carries `{expected}`, got {labels:?}"
        );
    }
    app.choose_menu_item("Play Next").unwrap();
    app.wait_for("text:playback 001 4")
        .expect("the menu's Play Next acts on the focused entry");
}

#[test]
fn alt_up_down_reorders_the_playlist_and_keeps_the_cursor_on_the_entry() {
    let (mut app, _) = playlist_probe();
    open_playlist(&mut app);

    focus_list_row(&mut app, 3);
    app.press_key("alt+down").unwrap();
    read_store(&mut app);
    app.wait_for("text:/^store 000,001,002,004,003,/")
        .expect("Alt+Down moves the focused entry down the store order");
    wait_for_row_title(&mut app, 3, "List 004");
    app.press_key("enter").unwrap();
    wait_for_selection(&mut app, "id:playlist-list >> id:track-row >> nth=4");

    app.press_key("alt+up").unwrap();
    read_store(&mut app);
    app.wait_for("text:/^store 000,001,002,003,004,/")
        .expect("Alt+Up moves it back");
    wait_for_row_title(&mut app, 3, "List 003");
    app.press_key("enter").unwrap();
    wait_for_selection(&mut app, "id:playlist-list >> id:track-row >> nth=3");

    // The ends are no-ops: the first entry has nowhere to go up.
    focus_list_row(&mut app, 0);
    app.press_key("alt+up").unwrap();
    read_store(&mut app);
    app.wait_for("text:/^store 000,001,002,003,/")
        .expect("Alt+Up at the top leaves the order alone");
}

#[test]
fn delete_and_backspace_remove_the_focused_entry_and_land_on_the_neighbour() {
    let (mut app, _) = playlist_probe();
    open_playlist(&mut app);

    focus_list_row(&mut app, 2);
    app.press_key("delete").unwrap();
    read_store(&mut app);
    app.wait_for("text:/^store 000,001,003,/")
        .expect("Delete removes the focused entry from the store");
    wait_for_row_title(&mut app, 2, "List 003");
    app.press_key("enter").unwrap();
    wait_for_selection(&mut app, "id:playlist-list >> id:track-row >> nth=2");

    app.press_key("backspace").unwrap();
    read_store(&mut app);
    app.wait_for("text:/^store 000,001,004,/")
        .expect("Backspace removes the focused entry from the store");
    wait_for_row_title(&mut app, 2, "List 004");
    app.press_key("enter").unwrap();
    wait_for_selection(&mut app, "id:playlist-list >> id:track-row >> nth=2");
}

#[test]
fn a_missing_playlist_entry_has_no_playback_verb_but_reorders_and_removes() {
    let (mut app, borders) = playlist_probe();
    open_playlist(&mut app);

    focus_list_row(&mut app, MISSING_AT);
    let missing = app.screen().id("id:playlist-missing").unwrap();
    assert_eq!(
        top_border(&borders, missing),
        ring_color(riff_gui_theme::Palette::dark()),
        "the dangling entry paints the cursor ring"
    );
    app.press_key("ctrl+enter").unwrap();
    app.wait_for("text:playback - 0")
        .expect("a dangling entry has no track to play");

    app.press_key("alt+down").unwrap();
    read_store(&mut app);
    app.wait_for("text:/^store 000,001,002,003,004,005,006,missing,007,/")
        .expect("Alt+Down reorders the dangling entry like any other");
    app.wait_until(
        "the dangling row moves below its neighbour",
        Duration::from_secs(3),
        missing_below_six,
    )
    .expect("the stage repaints the reordered entry");

    app.press_key("shift+f10").unwrap();
    let menu = app.menu().expect("the dangling entry's menu opens");
    let labels: Vec<&str> = menu.iter().map(|entry| entry.label.as_str()).collect();
    for expected in ["Move Up", "Move Down", "Remove from Playlist"] {
        assert!(
            labels.contains(&expected),
            "the dangling entry's menu carries `{expected}`, got {labels:?}"
        );
    }
    app.choose_menu_item("Remove from Playlist").unwrap();
    read_store(&mut app);
    app.wait_for("text:/^store 000,001,002,003,004,005,006,007,/")
        .expect("Remove from Playlist drops the dangling entry");
    app.wait_until(
        "the dangling row leaves the stage",
        Duration::from_secs(3),
        |screen| screen.count("id:playlist-missing").unwrap_or(0) == 0,
    )
    .expect("the stage drops the removed entry");
    app.press_key("enter").unwrap();
    wait_for_selection(&mut app, "id:playlist-list >> id:track-row >> nth=7");
}

/// A dangling entry names its file, not the whole path, and its menu is the
/// same remove path the keyboard has. The full path stays in the tooltip.
#[test]
fn a_missing_playlist_entry_names_its_file_and_removes_from_its_menu() {
    let (mut app, _) = playlist_probe();
    open_playlist(&mut app);
    app.wait_for("id:playlist-missing").unwrap();
    assert_eq!(
        text_of(&app, "id:playlist-missing-name"),
        "missing.wav",
        "the label is the file name, not the path"
    );

    app.right_click("id:playlist-missing").unwrap();
    let menu = app.menu().expect("the dangling entry's context menu opens");
    let labels: Vec<&str> = menu.iter().map(|entry| entry.label.as_str()).collect();
    assert!(
        labels.contains(&"Remove from Playlist"),
        "the dangling entry's menu still removes it, got {labels:?}"
    );
    app.choose_menu_item("Remove from Playlist").unwrap();
    read_store(&mut app);
    app.wait_for("text:/^store 000,001,002,003,004,005,006,007,/")
        .expect("the menu removes the dangling entry");
}

/// The dangling row's own remove control: the pointer path that needs no
/// menu and no keyboard.
#[test]
fn the_missing_rows_remove_control_drops_the_entry() {
    let (mut app, _) = playlist_probe();
    open_playlist(&mut app);
    app.wait_for("id:playlist-missing-remove").unwrap();
    app.press("id:playlist-missing-remove").unwrap();
    read_store(&mut app);
    app.wait_for("text:/^store 000,001,002,003,004,005,006,007,/")
        .expect("the row control removes the dangling entry");
}

#[test]
fn custom_smart_list_rows_join_the_cursor_and_do_not_reorder() {
    let (mut app, borders) = playlist_probe();
    open_smart_lists_pane(&mut app);
    app.press("id:nav-list-probe-picks").unwrap();
    app.wait_for("id:custom-list-list")
        .expect("the saved list's stage opens");

    focus_list_row(&mut app, 0);
    let first = app
        .screen()
        .id("id:custom-list-list >> id:track-row >> nth=0")
        .unwrap();
    assert_eq!(
        top_border(&borders, first),
        ring_color(riff_gui_theme::Palette::dark()),
        "the cursor rings the focused custom-list entry"
    );

    app.press_key("enter").unwrap();
    wait_for_selection(&mut app, "id:custom-list-list >> id:track-row >> nth=0");
    app.press_key("ctrl+enter").unwrap();
    app.wait_for("text:playback 000 1")
        .expect("Ctrl+Enter plays the focused custom-list entry");

    // A rule- or sort-derived order has no manual reorder: the key leaves
    // both the store order and the cursor alone.
    app.press_key("alt+down").unwrap();
    read_store(&mut app);
    assert_eq!(
        text_of(&app, "id:custom-list-list >> id:row-title >> nth=0"),
        "List 000",
        "Alt+Down leaves a custom list's order alone"
    );
    app.press_key("enter").unwrap();
    wait_for_selection(&mut app, "id:custom-list-list >> id:track-row >> nth=0");
}

#[test]
fn builtin_smart_list_rows_join_the_cursor_and_play() {
    let (mut app, borders) = playlist_probe();
    open_smart_lists_pane(&mut app);
    app.press("id:nav-favorites").unwrap();
    app.wait_for("id:smart-list-list")
        .expect("the built-in list's stage opens");

    focus_list_row(&mut app, 1);
    let second = app
        .screen()
        .id("id:smart-list-list >> id:track-row >> nth=1")
        .unwrap();
    assert_eq!(
        top_border(&borders, second),
        ring_color(riff_gui_theme::Palette::dark()),
        "the cursor rings the focused built-in-list entry"
    );

    app.press_key("enter").unwrap();
    wait_for_selection(&mut app, "id:smart-list-list >> id:track-row >> nth=1");
    app.press_key("ctrl+enter").unwrap();
    app.wait_for("text:playback 001 1")
        .expect("Ctrl+Enter plays the focused built-in-list entry");

    app.press_key("alt+down").unwrap();
    read_store(&mut app);
    assert_eq!(
        text_of(&app, "id:smart-list-list >> id:row-title >> nth=0"),
        "List 000",
        "Alt+Down leaves a built-in list's order alone"
    );
    app.press_key("enter").unwrap();
    wait_for_selection(&mut app, "id:smart-list-list >> id:track-row >> nth=1");
}

#[test]
fn playlist_header_actions_are_tab_stops_with_the_ring() {
    let (mut app, borders) = playlist_probe();
    open_playlist(&mut app);
    let expected = ring_color(riff_gui_theme::Palette::dark());

    for selector in [
        "id:playlist-play",
        "id:playlist-shuffle",
        "id:playlist-rename",
        "id:playlist-delete",
    ] {
        tab_until_ring(&mut app, &borders, selector, expected);
    }

    // Back to Play: the header action is a native stop, so Enter activates
    // it through the platform's own press.
    for _ in 0..3 {
        app.press_key("shift+tab").unwrap();
    }
    app.press_key("enter").unwrap();
    app.wait_for("text:playback 000 30")
        .expect("Enter on the Tab-focused Play action plays the whole playlist");
}

#[test]
fn smart_list_header_actions_are_tab_stops_with_the_ring() {
    let expected = ring_color(riff_gui_theme::Palette::dark());

    let (mut app, borders) = playlist_probe();
    open_smart_lists_pane(&mut app);
    app.press("id:nav-list-probe-picks").unwrap();
    app.wait_for("id:custom-list-list").unwrap();
    for gone in [
        "id:custom-list-shuffle",
        "id:custom-list-edit",
        "id:custom-list-rename",
        "id:custom-list-duplicate",
        "id:custom-list-delete",
    ] {
        assert_eq!(
            app.screen().count(gone).unwrap_or(0),
            0,
            "`{gone}` moved into the overflow"
        );
    }
    tab_until_ring(&mut app, &borders, "id:custom-list-more", expected);

    let (mut app, borders) = playlist_probe();
    open_smart_lists_pane(&mut app);
    app.press("id:nav-favorites").unwrap();
    app.wait_for("id:smart-list-list").unwrap();
    tab_until_ring(&mut app, &borders, "id:smart-list-play", expected);
}

/// The custom smart list's delete band is layer 3 too: once armed, Escape
/// closes only the band and the list keeps the stage.
#[test]
fn escape_closes_the_custom_list_delete_band_and_keeps_the_list() {
    let (mut app, _) = playlist_probe();
    open_smart_lists_pane(&mut app);
    app.press("id:nav-list-probe-picks").unwrap();
    app.wait_for("id:custom-list-list").unwrap();

    app.press("id:custom-list-more").unwrap();
    app.choose_menu_item("Delete list").unwrap();
    app.wait_for("id:custom-list-delete-band")
        .expect("the delete band is armed");

    app.press_key("escape").unwrap();
    app.wait_for_gone("id:custom-list-delete-band", Duration::from_secs(2))
        .expect("Escape disarms the delete");
    app.wait_for("id:custom-list-list")
        .expect("the band's Escape deletes nothing");
}

#[test]
fn playlist_entry_menu_moves_and_removes_from_the_keyboard() {
    let (mut app, _) = playlist_probe();
    open_playlist(&mut app);

    focus_list_row(&mut app, 1);
    app.press_key("shift+f10").unwrap();
    app.choose_menu_item("Move Down").unwrap();
    read_store(&mut app);
    app.wait_for("text:/^store 000,002,001,003,/")
        .expect("the menu's Move Down reorders the entry");

    app.press_key("shift+f10").unwrap();
    app.choose_menu_item("Move Up").unwrap();
    read_store(&mut app);
    app.wait_for("text:/^store 002,000,001,003,/")
        .expect("the menu's Move Up reorders the entry");

    app.press_key("shift+f10").unwrap();
    app.choose_menu_item("Remove from Playlist").unwrap();
    read_store(&mut app);
    app.wait_for("text:/^store 002,001,003,/")
        .expect("the menu's Remove from Playlist drops the entry");
}

#[test]
fn edit_tags_on_a_playlist_entry_mounts_and_saves() {
    let (mut app, _) = playlist_probe();
    open_playlist(&mut app);

    app.right_click("id:playlist-list >> id:track-row >> nth=0")
        .unwrap();
    app.choose_menu_item("Edit Tags").unwrap();

    app.wait_for("id:tag-editor")
        .expect("a playlist entry's Edit Tags mounts the editor");
    app.wait_until(
        "the editor holds the entry's title",
        Duration::from_secs(2),
        |screen| screen.input_text("id:tag-field-0").ok().flatten() == Some("List 000"),
    )
    .unwrap();

    app.clear("id:tag-field-0").unwrap();
    app.type_text("id:tag-field-0", "Renamed").unwrap();
    app.press("id:tag-save-track").unwrap();
    app.press("id:read-tag-requests").unwrap();
    app.wait_for("text:tag requests 1")
        .expect("the save reaches the tag-edit service");

    app.press_key("escape").unwrap();
    app.wait_for_gone("id:tag-editor", Duration::from_secs(2))
        .expect("Escape cancels the editor");
    app.wait_for("id:inspector")
        .expect("Properties stays after the editor closes");

    app.press_key("escape").unwrap();
    app.wait_for_gone("id:inspector", Duration::from_secs(2))
        .expect("the next Escape closes the playlist's Properties pane");
}

// --- Now Playing (ticket 07) ------------------------------------------------

#[test]
fn escape_closes_now_playing_and_returns_to_the_library() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    open_now_playing_from_the_keyboard(&mut app);

    app.press_key("escape").unwrap();
    app.wait_for_gone("id:now-playing", Duration::from_secs(2))
        .expect("Escape leaves Now Playing");
    app.wait_for("id:track-list")
        .expect("the Library listing is back");
}

#[test]
fn the_now_playing_close_control_rings_and_closes() {
    let expected = ring_color(riff_gui_theme::Palette::dark());
    let (mut app, borders) = actions_ring_probe();
    open_now_playing_from_the_keyboard(&mut app);

    tab_until_ring(&mut app, &borders, "id:now-playing-close", expected);
    app.press_key("enter").unwrap();
    app.wait_for_gone("id:now-playing", Duration::from_secs(2))
        .expect("Enter on the close control leaves Now Playing");
}

/// The documented full metadata set: title and artist hold their own lines,
/// the album line carries the album and its album artist, and the detail
/// line carries year, genre and the file's track number.
#[test]
fn now_playing_names_the_whole_metadata_set() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("text:Probe 000").unwrap();
    app.press("id:transport-play").unwrap();
    app.wait_for("label:Pause").unwrap();
    app.press("id:player-now-playing").unwrap();
    app.wait_for("id:now-playing").unwrap();

    app.wait_for("text:Probe Album · Probe Album Artist")
        .expect("the album line carries the album and its album artist");
    app.wait_for("text:2024 · Probe Genre · Track 1")
        .expect("the detail line carries year, genre and track number");
}

#[test]
fn opening_now_playing_from_the_keyboard_focuses_the_close_control() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    step_to_chrome(&mut app, 1);
    app.clear_commands();
    app.press_key("enter").unwrap();
    app.wait_for("id:now-playing").unwrap();

    let close = app.screen().id("id:now-playing-close").unwrap();
    app.wait_until(
        "the close control takes the keyboard focus",
        Duration::from_secs(3),
        move |screen| {
            screen
                .commands()
                .iter()
                .any(|(id, command)| *id == close && *command == Command::Focus)
        },
    )
    .expect("a keyboard open moves the platform focus into the view");

    // A pointer open does not steal the keyboard focus.
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:now-playing", Duration::from_secs(2))
        .unwrap();
    app.clear_commands();
    app.press("id:player-now-playing").unwrap();
    app.wait_for("id:now-playing").unwrap();
    let close = app.screen().id("id:now-playing-close").unwrap();
    assert!(
        !app.screen()
            .commands()
            .iter()
            .any(|(id, command)| *id == close && *command == Command::Focus),
        "a pointer open must not move the keyboard focus"
    );
}

#[test]
fn the_seek_and_volume_sliders_ring_and_the_seek_arrows_nudge() {
    let expected = ring_color(riff_gui_theme::Palette::dark());
    let (mut app, borders) = actions_ring_probe();
    open_now_playing_from_the_keyboard(&mut app);

    tab_until_ring(&mut app, &borders, "id:now-playing-seek-ring", expected);
    app.press_key("right").unwrap();
    app.wait_until(
        "the seek thumb's arrow nudge reaches the session",
        Duration::from_secs(3),
        |screen| {
            screen
                .texts()
                .iter()
                .any(|text| text.contains("position=10.1"))
        },
    )
    .expect("Right on the focused seek slider nudges the position");

    tab_until_ring(&mut app, &borders, "id:seek-ring", expected);
    tab_until_ring(&mut app, &borders, "id:volume-ring", expected);
}

// --- Settings, tag editor and smart editor (ticket 09) ----------------------

/// The dedicated Linux headless probe for the form Tab rings: the production
/// shell over the shell probe's runtime, with the engine reporting Linux.
fn linux_shell_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<ShellProbeApp>());
    config.environment.os = nsh_core::platform::Os::Linux;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

/// The same Linux engine over the track-list probe: the tag editor's form
/// needs a selectable track, which the shell probe's empty library lacks.
fn linux_list_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<ListProbeApp>());
    config.environment.os = nsh_core::platform::Os::Linux;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

/// The Linux engine over the flow probe: the smart editor's rule form.
fn linux_flow_desktop() -> EngineConfig {
    let mut config =
        EngineConfig::new(crate::windowed_root::<crate::nsh_flow_tests::FlowProbeApp>());
    config.environment.os = nsh_core::platform::Os::Linux;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

fn shell_ring_probe() -> (Headless, BorderMap) {
    let mut app = Headless::start(linux_shell_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    let borders = border_observer(&mut app);
    (app, borders)
}

fn flow_probe_desktop() -> EngineConfig {
    let mut config =
        EngineConfig::new(crate::windowed_root::<crate::nsh_flow_tests::FlowProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

#[test]
fn opening_settings_from_the_keyboard_lands_the_cursor_on_its_first_page_row() {
    let ring = ring_color(riff_gui_theme::Palette::dark());
    let (mut app, borders) = ring_probe();
    for _ in 0..(11 + 1) {
        app.press_key("down").unwrap();
    }
    for _ in 0..5 {
        app.press_key("down").unwrap();
    }
    app.press_key("enter").unwrap();
    app.wait_for("id:settings").unwrap();
    let first = app.screen().id("id:settings-page-library").unwrap();
    assert_eq!(
        top_border(&borders, first),
        ring,
        "a keyboard open lands the cursor on the first Settings page row"
    );
    app.press_key("down").unwrap();
    let playback = app.screen().id("id:settings-page-playback").unwrap();
    assert_eq!(
        top_border(&borders, playback),
        ring,
        "Down walks the Settings page rows in display order"
    );
    app.press_key("enter").unwrap();
    app.wait_for("id:settings-playback").unwrap();
    assert!(
        app.screen().selected("id:settings-page-playback").unwrap(),
        "Enter selects the focused Settings page in place"
    );
    assert_eq!(
        text_of(&app, "id:settings-title"),
        "Playback",
        "the stage names the selected page"
    );

    // Folding the active Settings tab clears the hidden row cursor.
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for_gone("id:settings-pane", Duration::from_secs(2))
        .expect("clicking the active Settings tab folds its pane");
    app.wait_for("id:settings-playback")
        .expect("the Settings stage stays on its selected page");
    app.press_key("down").unwrap();
    let search = app.screen().id("id:search").unwrap();
    assert_eq!(
        top_border(&borders, search),
        ring,
        "the folded pane's hidden rows cannot hold the cursor"
    );

    // A pointer open leaves the cursor where it was.
    let (mut pointer_app, pointer_borders) = ring_probe();
    pointer_app.press("id:rail-tab-settings").unwrap();
    pointer_app.wait_for("id:settings").unwrap();
    let first = pointer_app.screen().id("id:settings-page-library").unwrap();
    assert_ne!(
        top_border(&pointer_borders, first),
        ring,
        "a pointer open does not move the traversal cursor"
    );
}

#[test]
fn escape_closes_settings_back_to_the_previous_tab() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    for _ in 0..(11 + 1) {
        app.press_key("down").unwrap();
    }
    for _ in 0..5 {
        app.press_key("down").unwrap();
    }
    app.press_key("enter").unwrap();
    app.wait_for("id:settings").unwrap();

    app.press_key("escape").unwrap();
    app.wait_for_gone("id:settings", Duration::from_secs(2))
        .expect("Escape leaves Settings");
    app.wait_for("id:track-list").unwrap();
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
}

#[test]
fn settings_forms_paint_the_tab_ring() {
    let expected = ring_color(riff_gui_theme::Palette::dark());
    let (mut app, borders) = shell_ring_probe();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings").unwrap();

    tab_until_ring(&mut app, &borders, "id:settings-page-library", expected);

    // The page's primary action carries the same reserved ring; a colour
    // without a border width would paint nothing here.
    let add = app.screen().id("id:library-add").unwrap();
    let add_bounds = bounds_of(&app, add);
    let focused = tab_until_ring(&mut app, &borders, "id:library-add", expected);
    assert_eq!(
        bounds_of(&app, focused),
        add_bounds,
        "the primary settings button keeps its geometry when its Tab ring appears"
    );
    assert!(
        top_border_width(&borders, focused) > 0.0,
        "the primary settings button has a reserved border width to paint its ring"
    );

    app.press("id:settings-page-appearance").unwrap();
    app.wait_for("id:settings-appearance").unwrap();
    tab_until_ring(&mut app, &borders, "id:settings-appearance-light", expected);
    tab_until_ring(
        &mut app,
        &borders,
        "id:settings-reduce-motion-toggle",
        expected,
    );

    app.press("id:settings-appearance-dark-high-contrast")
        .unwrap();
    let high = ring_color(riff_gui_theme::Palette::dark().high_contrast());
    tab_until_ring(&mut app, &borders, "id:settings-page-library", high);

    app.press("id:settings-appearance-light-high-contrast")
        .unwrap();
    let light_high = ring_color(riff_gui_theme::Palette::light().high_contrast());
    tab_until_ring(&mut app, &borders, "id:settings-page-library", light_high);
}

/// The switch's drawn track is 32 x 18; its invisible hit slop grows the
/// press target to 44 px, so a press just outside the pill still toggles it.
#[test]
fn the_switch_press_target_reaches_past_its_drawn_track() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings").unwrap();
    app.press("id:settings-page-appearance").unwrap();
    app.wait_for("id:settings-appearance").unwrap();

    let toggle = "id:settings-reduce-motion-toggle";
    assert_eq!(
        app.screen().accessibility_state(toggle).unwrap().checked,
        Some(Checked::False),
        "the switch opens off"
    );
    app.press_at(toggle, point(px(-4.0), px(-4.0))).unwrap();
    app.wait_until(
        "the press outside the pill reaches the switch",
        Duration::from_secs(2),
        |screen| screen.accessibility_state(toggle).unwrap().checked == Some(Checked::True),
    )
    .expect("the 4 px-out press toggles the switch");
}

/// About names the project's real license, opens the in-app license sheet
/// (not the browser) and lists the bundled components with linked licenses.
#[test]
fn the_about_page_opens_the_license_sheet() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings").unwrap();
    app.press("id:settings-page-about").unwrap();
    app.wait_for("id:settings-about").unwrap();
    app.wait_for("text:Apache-2.0")
        .expect("About names Apache-2.0, not MIT");
    app.wait_for("id:about-notice-plex").unwrap();
    app.wait_for("id:about-notice-lucide").unwrap();
    app.wait_for("id:about-notice-nsh").unwrap();
    app.wait_for("id:about-notice-chromaprint-next").unwrap();

    let handed_off = app.screen().opened_urls().len();
    // The font, icon and UI toolkit rows hand their canonical license text
    // to the platform's URL opener.
    for (link, label, url) in [
        (
            "id:about-notice-plex-license",
            "the IBM Plex Sans license opens its canonical text",
            "https://openfontlicense.org",
        ),
        (
            "id:about-notice-lucide-license",
            "the Lucide icons license opens its canonical text",
            "https://opensource.org/licenses/ISC",
        ),
        (
            "id:about-notice-nsh-license",
            "the nsh license opens its canonical text",
            "https://www.apache.org/licenses/LICENSE-2.0",
        ),
    ] {
        app.press(link).unwrap();
        app.wait_until(label, Duration::from_secs(2), |screen| {
            screen
                .opened_urls()
                .iter()
                .any(|opened| opened.as_str() == url)
        })
        .unwrap_or_else(|e| panic!("{link}: {e}"));
    }

    // The dual-licensed engine's row opens the in-app license sheet (where
    // both texts are linked) and hands no URL to the platform itself.
    app.press("id:about-notice-chromaprint-next-license")
        .unwrap();
    app.wait_for("id:license-sheet")
        .expect("the chromaprint-next license opens the license sheet");
    assert_eq!(
        app.screen().opened_urls().len(),
        handed_off + 3,
        "opening the license sheet from a bundled notice hands no URL to the platform"
    );
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:license-sheet", Duration::from_secs(2))
        .expect("Escape closes the license sheet");
    app.wait_for("id:settings-about").unwrap();

    // The license name opens the in-app sheet and hands no URL to the
    // platform from the About page itself.
    let handed_off = app.screen().opened_urls().len();
    app.press("id:about-license-link").unwrap();
    app.wait_for("id:license-sheet")
        .expect("the license name opens the license sheet");
    app.wait_for("id:license-sheet >> text:Licenses")
        .expect("the sheet is titled Licenses");
    assert_eq!(
        app.screen().opened_urls().len(),
        handed_off,
        "opening the sheet from About hands no URL to the platform"
    );
    let close = app.screen().id("id:license-sheet-close").unwrap();
    app.wait_until(
        "the license sheet's Close control takes the keyboard focus",
        Duration::from_secs(3),
        move |screen| {
            screen
                .commands()
                .iter()
                .any(|(id, command)| *id == close && *command == Command::Focus)
        },
    )
    .expect("focus starts inside the license sheet, on Close");

    // The body carries the chromaprint-next attribution and the three links.
    // The notice is one plain-text node, so read the sheet's text as a whole.
    let sheet_text = app.screen().texts().join("\n");
    assert!(
        sheet_text.contains("chromaprint-next 0.1.0"),
        "the attribution notice names the engine and version"
    );
    assert!(
        sheet_text.contains("8a952942731aad8751aff27356ad0924e8565162"),
        "the attribution notice names the pinned commit"
    );
    assert!(
        sheet_text.contains("Lukas Lalinsky"),
        "the attribution notice names the original Chromaprint copyright holder"
    );
    app.wait_for("id:license-sheet-apache").unwrap();
    app.wait_for("id:license-sheet-mit").unwrap();
    app.wait_for("id:license-sheet-lgpl").unwrap();

    // Each link hands its canonical URL to the platform's URL opener.
    app.press("id:license-sheet-apache").unwrap();
    app.wait_until(
        "the Apache link opens its canonical text",
        Duration::from_secs(2),
        |screen| {
            screen
                .opened_urls()
                .iter()
                .any(|url| url.as_str() == "https://www.apache.org/licenses/LICENSE-2.0")
        },
    )
    .expect("the Apache link opens");
    app.press("id:license-sheet-mit").unwrap();
    app.wait_until(
        "the MIT link opens the crate's license file",
        Duration::from_secs(2),
        |screen| {
            screen.opened_urls().iter().any(|url| {
                url.as_str()
                    == "https://raw.githubusercontent.com/attilagyorffy/chromaprint-next/8a952942731aad8751aff27356ad0924e8565162/chromaprint-next/LICENSE-MIT"
            })
        },
    )
    .expect("the MIT link opens");
    app.press("id:license-sheet-lgpl").unwrap();
    app.wait_until(
        "the LGPL link opens the crate's license file",
        Duration::from_secs(2),
        |screen| {
            screen.opened_urls().iter().any(|url| {
                url.as_str()
                    == "https://raw.githubusercontent.com/attilagyorffy/chromaprint-next/8a952942731aad8751aff27356ad0924e8565162/chromaprint-next/LICENSE-LGPL-2.1"
            })
        },
    )
    .expect("the LGPL link opens");

    // Escape closes the sheet and Settings stays where it was.
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:license-sheet", Duration::from_secs(2))
        .expect("Escape closes the license sheet");
    app.wait_for("id:settings-about")
        .expect("closing the sheet leaves Settings where it was");

    // The Close control does the same.
    app.press("id:about-license-link").unwrap();
    app.wait_for("id:license-sheet").unwrap();
    app.press("id:license-sheet-close").unwrap();
    app.wait_for_gone("id:license-sheet", Duration::from_secs(2))
        .expect("Close dismisses the license sheet");
    app.wait_for("id:settings-about")
        .expect("Settings stays after Close");
}

/// The bundled-components sheet lists deep lossless verification with its
/// MPL-2.0 license when the build compiled the deep lossless verification
/// feature in, and omits it otherwise. The row names the feature in user
/// language, never the bundled library.
#[test]
fn the_about_page_lists_deep_lossless_verification_with_its_mpl_license_when_compiled_in() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings").unwrap();
    app.press("id:settings-page-about").unwrap();
    app.wait_for("id:settings-about").unwrap();

    if !riff_backend::composition::deep_fidelity_available() {
        assert_eq!(
            app.screen()
                .count("id:about-notice-deep-loss-verification")
                .unwrap_or(0),
            0,
            "a build without deep-fidelity omits the deep lossless verification notice"
        );
        return;
    }

    app.wait_for("id:about-notice-deep-loss-verification")
        .expect("the bundled sheet lists deep lossless verification");
    app.wait_for("id:about-notice-deep-loss-verification >> text:Deep lossless verification")
        .expect("the row names deep lossless verification, not the library");
    app.wait_for("id:about-notice-deep-loss-verification >> text:Mozilla Public License 2.0")
        .expect("the deep lossless verification row names its MPL-2.0 license");

    app.press("id:about-notice-deep-loss-verification-license")
        .unwrap();
    app.wait_until(
        "the deep lossless verification license link opens the MPL-2.0 text",
        Duration::from_secs(2),
        |screen| {
            screen
                .opened_urls()
                .iter()
                .any(|url| url.as_str() == "https://www.mozilla.org/MPL/2.0/")
        },
    )
    .expect("the deep lossless verification license link opens its canonical text");
}

/// While the license sheet covers the app, a global shortcut (Space) does not
/// act on the page behind it, and F1/`?` open nothing: only one shell sheet
/// is ever visible, and the license opener refuses behind the keyboard
/// reference.
#[test]
fn the_license_sheet_stands_down_global_keys_and_refuses_a_peer_sheet() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings").unwrap();
    app.press("id:settings-page-about").unwrap();
    app.wait_for("id:settings-about").unwrap();

    // Open the license sheet. While it is open F1/`?` open nothing over it:
    // only one shell sheet is ever visible.
    app.press("id:about-license-link").unwrap();
    app.wait_for("id:license-sheet").unwrap();
    app.press_key("f1").unwrap();
    app.settle();
    assert!(
        app.screen().id("id:shortcut-sheet").is_err(),
        "F1 is refused while the license sheet is open"
    );
    app.press_key("shift+/").unwrap();
    app.settle();
    assert!(
        app.screen().id("id:shortcut-sheet").is_err(),
        "`?` is refused while the license sheet is open"
    );
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:license-sheet", Duration::from_secs(2))
        .expect("Escape closes the license sheet");
    app.wait_for("id:settings-about").unwrap();

    // The keyboard reference is the only sheet present; the About license
    // name is covered by it, so only one sheet's test id is ever on screen.
    app.press_key("f1").unwrap();
    app.wait_for("id:shortcut-sheet").unwrap();
    assert!(
        app.screen().id("id:license-sheet").is_err(),
        "the keyboard reference is the only sheet present"
    );
    app.press("id:shortcut-sheet-close").unwrap();
    app.wait_for_gone("id:shortcut-sheet", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:settings-about").unwrap();

    // A global key (Space) does not act on the page behind the sheet: the
    // actions probe starts playing, so the play button shows Pause, and
    // Space leaves it there. Space may close the sheet itself by pressing
    // its focused Close control — the modal's own action, not the page's.
    app.press("id:about-license-link").unwrap();
    app.wait_for("id:license-sheet").unwrap();
    app.wait_for("label:Pause").unwrap();
    app.press_key("space").unwrap();
    app.settle();
    app.wait_for("label:Pause")
        .expect("Space does not toggle playback while the sheet covers the app");
    assert!(
        app.screen().id("id:shortcut-sheet").is_err(),
        "no second sheet is present over the license sheet"
    );
}

/// The About page's Updates and Links cards: the manual check drives the
/// inline status line through every state without opening a URL, and the
/// download button plus both static links stay present and hand only the two
/// hardcoded URLs to the platform.
#[test]
fn the_about_page_offers_the_update_check_and_static_links() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings").unwrap();
    app.press("id:settings-page-about").unwrap();
    app.wait_for("id:settings-about").unwrap();

    // Both new cards and all four controls render in Idle; the empty status
    // line draws no element.
    for id in [
        "id:settings-about-updates",
        "id:settings-about-links",
        "id:about-check-update",
        "id:about-download-update",
        "id:about-homepage-link",
        "id:about-repo-link",
    ] {
        app.wait_for(id)
            .unwrap_or_else(|error| panic!("{id}: {error}"));
    }
    assert!(
        app.screen().id("id:about-update-status").is_err(),
        "Idle renders no status line"
    );
    app.wait_for("label:Check for updates").unwrap();
    app.wait_for("label:Download update").unwrap();

    let opened = app.screen().opened_urls().len();

    // The check press sets Checking through the bridge trigger; the mock
    // runtime's inert port leaves it in flight, proving the status line and
    // the stable-id button label react without opening any URL.
    app.press("id:about-check-update").unwrap();
    crate::wait_text(&mut app, "id:about-update-status", "Checking for updates…");
    app.wait_for("id:about-check-update").unwrap();
    app.wait_for("label:Checking for updates…").unwrap();
    assert_eq!(
        app.screen().opened_urls().len(),
        opened,
        "the check press opens no URL"
    );

    // Each settled state renders its plan line, and the download button and
    // both links stay present regardless of the result.
    app.press("id:update-up-to-date").unwrap();
    crate::wait_text(
        &mut app,
        "id:about-update-status",
        &format!("riff {} is up to date", env!("CARGO_PKG_VERSION")),
    );
    app.press("id:update-available").unwrap();
    crate::wait_text(
        &mut app,
        "id:about-update-status",
        "riff 0.4.0 is available",
    );
    app.press("id:update-unavailable").unwrap();
    crate::wait_text(
        &mut app,
        "id:about-update-status",
        "Could not check for updates right now",
    );
    for id in [
        "id:about-download-update",
        "id:about-homepage-link",
        "id:about-repo-link",
    ] {
        app.wait_for(id)
            .unwrap_or_else(|error| panic!("{id}: {error}"));
    }
    app.wait_for("label:Check for updates").unwrap();
    assert_eq!(
        app.screen().opened_urls().len(),
        opened,
        "settling an update check opens no URL"
    );

    // The download button and both links hand only the two hardcoded URLs.
    let homepage = "https://strawberry-choco.github.io/riff";
    let repository = "https://github.com/strawberry-choco/riff";
    for (control, url) in [
        ("id:about-download-update", homepage),
        ("id:about-homepage-link", homepage),
        ("id:about-repo-link", repository),
    ] {
        app.press(control).unwrap();
        app.wait_until(
            &format!("{control} opens {url}"),
            Duration::from_secs(2),
            |screen| {
                screen
                    .opened_urls()
                    .iter()
                    .any(|opened| opened.as_str() == url)
            },
        )
        .unwrap_or_else(|error| panic!("{control}: {error}"));
    }

    // Returning to Idle clears the status line again.
    app.press("id:update-idle").unwrap();
    app.wait_for_gone("id:about-update-status", Duration::from_secs(2))
        .expect("Idle removes the status line");
}

/// The tag form's fields reserve the ring: on the Linux probe, Tab — not the
/// editor's auto-focus — reaches a later field and paints the palette ring,
/// in the dark family and in light high contrast.
#[test]
fn linux_tag_fields_paint_the_tab_ring() {
    for (mode, palette) in [
        (None, riff_gui_theme::Palette::dark()),
        (
            Some("id:settings-appearance-light-high-contrast"),
            riff_gui_theme::Palette::light().high_contrast(),
        ),
    ] {
        let mut app = Headless::start(linux_list_desktop()).unwrap();
        app.wait_for("id:track-list").unwrap();
        app.wait_for("text:Probe 000").unwrap();
        if let Some(mode) = mode {
            choose_palette_mode(&mut app, mode);
        }
        let borders = border_observer(&mut app);
        let expected = ring_color(palette);

        open_properties(&mut app);
        app.press("id:track-row >> nth=0").unwrap();
        app.wait_for("id:inspector >> text:Probe 000").unwrap();
        let close = app.screen().id("id:inspector-close").unwrap();
        let close_bounds = bounds_of(&app, close);
        let focused = shift_tab_until_ring(&mut app, &borders, "id:inspector-close", expected);
        assert_eq!(
            bounds_of(&app, focused),
            close_bounds,
            "the Properties close keeps its geometry when its Tab ring appears"
        );

        app.press("id:tag-edit-open").unwrap();
        app.wait_for("id:tag-editor").unwrap();

        // The first field takes focus on open; Tab moves to the next field,
        // which must paint the same reserved ring without moving.
        let second = app.screen().id("id:tag-field-1").unwrap();
        let field_bounds = bounds_of(&app, second);
        let focused = tab_until_ring(&mut app, &borders, "id:tag-field-1", expected);
        assert_eq!(
            bounds_of(&app, focused),
            field_bounds,
            "the tag field keeps its geometry when its Tab ring appears"
        );

        let cancel = app.screen().id("id:tag-cancel").unwrap();
        let cancel_bounds = bounds_of(&app, cancel);
        let focused = shift_tab_until_ring(&mut app, &borders, "id:tag-cancel", expected);
        assert_eq!(
            bounds_of(&app, focused),
            cancel_bounds,
            "the tag cancel keeps its geometry when its Tab ring appears"
        );

        let save = app.screen().id("id:tag-save-track").unwrap();
        let save_size = size_of(bounds_of(&app, save));
        let focused = tab_until_ring(&mut app, &borders, "id:tag-save-track", expected);
        assert_eq!(
            size_of(bounds_of(&app, focused)),
            save_size,
            "the tag save keeps its box when its Tab ring appears"
        );
    }
}

/// The smart editor's rule row is a form surface too: on the Linux probe,
/// Tab reaches its field control and paints the ring, in dark and light high
/// contrast.
#[test]
fn linux_smart_editor_fields_paint_the_tab_ring() {
    for (mode, palette) in [
        (None, riff_gui_theme::Palette::dark()),
        (
            Some("id:settings-appearance-light-high-contrast"),
            riff_gui_theme::Palette::light().high_contrast(),
        ),
    ] {
        let mut app = Headless::start(linux_flow_desktop()).unwrap();
        app.wait_for("id:player-bar").unwrap();
        if let Some(mode) = mode {
            choose_palette_mode(&mut app, mode);
        }
        let borders = border_observer(&mut app);
        let expected = ring_color(palette);

        app.press("id:rail-tab-smart-lists").unwrap();
        app.wait_for("id:smart-lists-pane").unwrap();
        app.press("id:smart-list-create").unwrap();
        app.wait_for("id:smart-editor").unwrap();
        tab_until_ring(&mut app, &borders, "id:smart-rule-field", expected);

        let save = app.screen().id("id:smart-save").unwrap();
        let save_size = size_of(bounds_of(&app, save));
        let focused = tab_until_ring(&mut app, &borders, "id:smart-save", expected);
        assert_eq!(
            size_of(bounds_of(&app, focused)),
            save_size,
            "the smart editor's Save keeps its box when its Tab ring appears"
        );
    }
}

#[test]
fn a_saved_tag_edit_settles_and_closes_the_form() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:Probe 000").expect("the rows prime");
    open_properties(&mut app);
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-editor").unwrap();

    app.clear("id:tag-field-0").unwrap();
    app.type_text("id:tag-field-0", "Renamed").unwrap();
    app.press("id:tag-save-track").unwrap();
    // The pump owns the batch: a clean settle writes the Saved line and
    // closes the session, so the form leaves with the outcome on the toast.
    app.wait_for_gone("id:tag-editor", Duration::from_secs(3))
        .expect("a clean save closes the editor");
}

#[test]
fn escape_cancels_the_tag_editor_then_closes_properties() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:Probe 000").unwrap();
    let borders = border_observer(&mut app);
    open_properties(&mut app);
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-editor").unwrap();

    // The first field takes the focus on open, and paints the ring.
    let expected = ring_color(riff_gui_theme::Palette::dark());
    app.wait_until(
        "the first tag field rings on open",
        Duration::from_secs(3),
        |screen| {
            screen.id("id:tag-field-0").is_ok_and(|id| {
                borders
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&id)
                    .is_some_and(|borders| borders.colors[0] == expected)
            })
        },
    )
    .expect("the tag editor focuses its first field with the ring");

    app.press_key("escape").unwrap();
    app.wait_for_gone("id:tag-editor", Duration::from_secs(2))
        .expect("Escape cancels the tag editor first");
    app.wait_for("id:inspector")
        .expect("Properties stays after the editor closes");

    app.press_key("escape").unwrap();
    app.wait_for_gone("id:inspector", Duration::from_secs(2))
        .expect("the next Escape closes Properties");
}

#[test]
fn a_dirty_smart_editor_asks_before_escape_discards() {
    let mut app = Headless::start(flow_probe_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.press("id:smart-list-create").unwrap();
    app.wait_for("id:smart-editor").unwrap();
    app.type_text("id:smart-name", "Keyboard draft").unwrap();

    app.press_key("escape").unwrap();
    app.wait_for("id:smart-discard-band")
        .expect("a dirty draft asks before Escape discards it");

    // Escape on the band closes the band, not the editor.
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:smart-discard-band", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:smart-editor").unwrap();

    app.press_key("escape").unwrap();
    app.wait_for("id:smart-discard-band").unwrap();
    app.press("id:smart-discard").unwrap();
    app.wait_for_gone("id:smart-editor", Duration::from_secs(2))
        .expect("Discard returns to the list");
}

// --- Queue rows (ticket 08) -------------------------------------------------

/// How many tracks the queue probe's live queue carries: a pinned current
/// plus six or seven upcoming rows, enough for the cursor to walk, promote
/// and remove, and to see a shuffled order rebase.
const QUEUE_PROBE_TRACKS: usize = 8;

#[derive(Clone, Copy)]
enum QueueSeed {
    /// A plain queue in library order, playing from the first track.
    Order,
    /// A regenerated shuffle order with its first pick already current —
    /// the queue shape the engine leaves after one advance.
    Shuffle,
    /// A queue parked with nothing playing: every queued track is upcoming
    /// and no pinned current row exists.
    Parked,
}

/// The queue probe: a live queue over eight resolved library tracks, under
/// the real shell. The readout carries the session facts the keyboard tests
/// assert (playback state, shuffle, the current track).
#[component]
pub(crate) fn QueueProbeApp() -> impl IntoElement {
    queue_probe(QueueSeed::Order)
}

#[component]
pub(crate) fn ShuffleQueueProbeApp() -> impl IntoElement {
    queue_probe(QueueSeed::Shuffle)
}

#[component]
pub(crate) fn ParkedQueueProbeApp() -> impl IntoElement {
    queue_probe(QueueSeed::Parked)
}

fn queue_probe(seed: QueueSeed) -> impl IntoElement {
    let tracks: Vec<Track> = (0..QUEUE_PROBE_TRACKS).map(probe_row).collect();
    let library_ids: Vec<TrackId> = tracks.iter().map(|track| track.id.clone()).collect();
    let mut queue = PlaybackQueue::new(library_ids.clone());
    if matches!(seed, QueueSeed::Shuffle) {
        queue.set_shuffle(true);
        // The lazy order regenerates on the first advance; consuming its
        // front leaves the same current + shuffled-upcoming shape the
        // engine holds mid-session.
        let _ = Continuation::after(&mut queue, Trigger::ManualNext);
    }
    let playing = matches!(seed, QueueSeed::Order | QueueSeed::Shuffle);
    let playback = Arc::new(Mutex::new(PlaybackSession {
        queue,
        playback_state: if playing {
            PlaybackState::Playing
        } else {
            PlaybackState::Stopped
        },
        current_position: PlaybackPosition {
            current: Duration::from_secs(10),
            total: Some(Duration::from_secs(180)),
        },
        current_volume: 0.5,
        ..PlaybackSession::default()
    }));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), library_ids);

    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

    let mut settings_store = MockSettingsStore::default();
    if matches!(seed, QueueSeed::Shuffle) {
        // `Preferences::hydrate` restores the persisted shuffle toggle onto
        // the live session; the probe's seeded order only survives with the
        // scalar in agreement.
        settings_store.state.scalars.shuffle = true;
    }
    let preferences = Preferences::hydrate(
        &playback,
        &Arc::new(Mutex::new(
            riff_backend::app::state::LibrarySession::default(),
        )),
        &settings_store,
        &ChannelTransport::new(unbounded().0),
    );

    // A parked queue's first queued track does not resolve, so the view has
    // no pinned current row while the upcoming window still holds the rest.
    // The queue's `current_index` stays 0, so its position mapping still
    // addresses that window.
    let library_tracks: Vec<Track> = if matches!(seed, QueueSeed::Parked) {
        tracks[1..].to_vec()
    } else {
        tracks
    };
    let library_map: std::collections::HashMap<TrackId, Track> = library_tracks
        .iter()
        .map(|track| (track.id.clone(), track.clone()))
        .collect();
    let library_total = library_tracks.len();
    let views = SessionViews::new(
        Box::new(MockLibraryQueryStore {
            library: library_map,
            flat: library_tracks,
            library_counts: riff_persistence::store::LibraryCounts {
                tracks: library_total,
                artists: 1,
                albums: 1,
                genres: 1,
            },
            ..MockLibraryQueryStore::default()
        }),
        Box::new(MockPlaylistStore::default()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );

    let runtime = mock_runtime(MockRuntime {
        playback,
        library: Arc::new(Mutex::new(
            riff_backend::app::state::LibrarySession::default(),
        )),
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        settings: Box::new(settings_store),
        session_views: views,
        tag_edits: Box::new(FakeTagEdits::new()),
        ..Default::default()
    });
    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());

    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_shell::install(
            model,
            riff_gui::composition::surfaces(),
        ))
        .child(
            text(move || {
                let view = state.playback.get();
                format!(
                    "queue-keys state={:?} shuffle={} current={} upnext={}",
                    view.state,
                    view.shuffle,
                    view.current
                        .as_ref()
                        .map_or("-", |track| track.id.0.as_str()),
                    view.up_next.len(),
                )
            })
            .test_id("queue-keys-view"),
        )
}

fn queue_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<QueueProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

fn shuffle_queue_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<ShuffleQueueProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

fn parked_queue_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<ParkedQueueProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config
}

/// The queue probe with the mount-batch border observer attached. The
/// projection's first tick is what makes the pinned row real, so every
/// caller starts once the live queue has its current and upcoming window.
fn queue_ring_probe() -> (Headless, BorderMap) {
    let mut app = Headless::start(queue_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for(
        "text:/queue-keys state=Playing shuffle=false current=/music/probe/000.wav upnext=7/",
    )
    .expect("the queue projection primed its current and upcoming window");
    let borders = border_observer(&mut app);
    (app, borders)
}

/// Every probe title, in library order.
fn queue_probe_titles() -> Vec<String> {
    (0..QUEUE_PROBE_TRACKS)
        .map(|index| format!("Probe {index:03}"))
        .collect()
}

/// The queue rows drawn under `scope`, read in screen order by their
/// accessibility labels. Scoping matters: the flat listing behind the panel
/// carries the same tracks, so only the queue surface names the row order
/// this test asserts.
fn queue_order(screen: &Screen, scope: &str, titles: &[String]) -> Vec<String> {
    let nodes = screen.layout_nodes();
    let mut rows: Vec<(f32, String)> = titles
        .iter()
        .filter_map(|title| {
            let id = screen.id(&format!("{scope} >> label:{title}")).ok()?;
            let node = nodes.iter().find(|node| node.id == id)?;
            Some((node.bounds.origin.y.0, title.clone()))
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, title)| title).collect()
}

#[test]
fn ctrl_u_opens_up_next_and_focuses_the_pinned_row() {
    let expected = ring_color(riff_gui_theme::Palette::dark());
    let (mut app, borders) = queue_ring_probe();

    app.press_key("ctrl+u").unwrap();
    app.wait_for("id:queue-panel").unwrap();
    app.wait_for("id:queue-current").unwrap();
    app.wait_for("id:queue-row").unwrap();

    let current = app.screen().id("id:queue-current").unwrap();
    assert_eq!(
        top_border(&borders, current),
        expected,
        "Ctrl+U lands the cursor on the pinned current row"
    );

    app.press_key("down").unwrap();
    let first = app.screen().id("id:queue-row >> nth=0").unwrap();
    assert_eq!(
        top_border(&borders, first),
        expected,
        "Down steps onto the first upcoming row"
    );
    assert_ne!(
        top_border(&borders, current),
        expected,
        "the pinned row no longer holds the cursor"
    );
}

/// A parked queue has no pinned row to focus: the segment's row 0 is the
/// first upcoming track, so Ctrl+U rings it, Shift+Enter promotes it, and
/// Delete removes exactly that row. The old shape counted a phantom pinned
/// row and both verbs stopped one row above the truth.
#[test]
fn a_parked_queue_focuses_promotes_and_removes_its_first_upcoming_row() {
    let expected = ring_color(riff_gui_theme::Palette::dark());
    let mut app = Headless::start(parked_queue_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:/queue-keys state=Stopped shuffle=false current=- upnext=7/")
        .expect("the parked session primed its upcoming window");
    let borders = border_observer(&mut app);

    app.press_key("ctrl+u").unwrap();
    app.wait_for("id:queue-panel").unwrap();
    app.wait_for("id:queue-row >> nth=5").unwrap();
    assert!(
        app.screen().id("id:queue-current").is_err(),
        "a parked queue draws no pinned current row"
    );
    let first = app.screen().id("id:queue-row >> nth=0").unwrap();
    assert_eq!(
        top_border(&borders, first),
        expected,
        "Ctrl+U focuses the first upcoming row"
    );

    let titles: Vec<String> = queue_probe_titles().into_iter().skip(1).collect();
    let before = queue_order(app.screen(), "id:queue-panel", &titles);
    assert_eq!(
        before.len(),
        QUEUE_PROBE_TRACKS - 1,
        "every resolved queue track is upcoming"
    );

    // Position 0 is already the next to play, so promote holds the order;
    // the point is that the verb reaches the row instead of a pinned guard.
    app.press_key("shift+enter").unwrap();
    assert_eq!(
        queue_order(app.screen(), "id:queue-panel", &titles),
        before,
        "Shift+Enter promotes the first upcoming row without removing it"
    );

    let removed = before[0].clone();
    app.press_key("delete").unwrap();
    let expected_after: Vec<String> = before.iter().skip(1).cloned().collect();
    let wait_titles = titles.clone();
    app.wait_until(
        "the first upcoming row is removed",
        Duration::from_secs(3),
        move |screen| queue_order(screen, "id:queue-panel", &wait_titles) == expected_after,
    )
    .unwrap();
    app.wait_for_gone(
        &format!("id:queue-panel >> label:{removed}"),
        Duration::from_secs(2),
    )
    .unwrap();
    let focused = app.screen().id("id:queue-row >> nth=0").unwrap();
    assert_eq!(
        top_border(&borders, focused),
        expected,
        "the cursor clamps onto the new first upcoming row"
    );
}

#[test]
fn the_keyboard_opened_queue_slot_focuses_the_pinned_row_and_a_pointer_open_does_not() {
    let expected = ring_color(riff_gui_theme::Palette::dark());
    let (mut app, borders) = queue_ring_probe();

    step_to_chrome(&mut app, 7);
    app.press_key("enter").unwrap();
    app.wait_for("id:queue-panel").unwrap();
    app.wait_for("id:queue-current").unwrap();
    let current = app.screen().id("id:queue-current").unwrap();
    assert_eq!(
        top_border(&borders, current),
        expected,
        "the keyboard-opened queue focuses its first row"
    );

    // Escape returns the cursor to the toggle; a pointer press reopens the
    // panel without moving it.
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:queue-panel", Duration::from_secs(2))
        .unwrap();
    app.press("id:queue-toggle").unwrap();
    app.wait_for("id:queue-panel").unwrap();
    app.wait_for("id:queue-current").unwrap();
    let current = app.screen().id("id:queue-current").unwrap();
    assert_ne!(
        top_border(&borders, current),
        expected,
        "a pointer open does not move the cursor onto a row"
    );
    let toggle = app.screen().id("id:queue-toggle").unwrap();
    assert_eq!(
        top_border(&borders, toggle),
        expected,
        "the cursor stays on the queue toggle"
    );
}

#[test]
fn enter_on_an_upcoming_row_plays_it_now() {
    let mut app = Headless::start(queue_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for(
        "text:/queue-keys state=Playing shuffle=false current=/music/probe/000.wav upnext=7/",
    )
    .expect("the queue projection primed its current and upcoming window");
    app.press_key("ctrl+u").unwrap();
    app.wait_for("id:queue-row >> nth=2").unwrap();

    let titles = queue_probe_titles();
    let before = queue_order(app.screen(), "id:queue-panel", &titles);
    assert_eq!(before.len(), 8, "the pinned row plus seven upcoming rows");

    // Queue(3) is the third upcoming row (overall index 3).
    for _ in 0..3 {
        app.press_key("down").unwrap();
    }
    let chosen = before[3].clone();
    app.press_key("enter").unwrap();

    app.wait_for(
        "text:/queue-keys state=Playing shuffle=false current=/music/probe/003.wav upnext=0/",
    )
    .expect("Enter plays the focused upcoming track now");
    app.wait_for("id:queue-panel >> id:queue-current")
        .expect("the played track becomes the pinned current row");
    app.wait_for(&format!("id:queue-panel >> label:{chosen}"))
        .expect("the pinned row names the track Enter played");
}

#[test]
fn delete_removes_the_focused_row_and_the_row_below_takes_its_place() {
    let expected_ring = ring_color(riff_gui_theme::Palette::dark());
    let (mut app, borders) = queue_ring_probe();
    app.press_key("ctrl+u").unwrap();
    app.wait_for("id:queue-row >> nth=2").unwrap();

    let titles = queue_probe_titles();
    let before = queue_order(app.screen(), "id:queue-panel", &titles);
    assert_eq!(before.len(), 8);

    for _ in 0..3 {
        app.press_key("down").unwrap();
    }
    let removed = before[3].clone();
    let below = before[4].clone();
    app.press_key("delete").unwrap();

    let expected: Vec<String> = before
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != 3)
        .map(|(_, title)| title.clone())
        .collect();
    let wait_titles = titles.clone();
    app.wait_until(
        "the window drops only the focused row",
        Duration::from_secs(3),
        move |screen| queue_order(screen, "id:queue-panel", &wait_titles) == expected,
    )
    .unwrap();
    app.wait_for_gone(
        &format!("id:queue-panel >> label:{removed}"),
        Duration::from_secs(2),
    )
    .unwrap();

    let after = queue_order(app.screen(), "id:queue-panel", &titles);
    assert_eq!(
        after[3], below,
        "the row directly below the removed one is the row at that index now"
    );
    let focused = app.screen().id("id:queue-row >> nth=2").unwrap();
    assert_eq!(
        top_border(&borders, focused),
        expected_ring,
        "the cursor stays on the removed row's index, now the row below it"
    );
}

#[test]
fn delete_on_the_last_upcoming_row_clamps_the_cursor_to_the_new_last() {
    let expected_ring = ring_color(riff_gui_theme::Palette::dark());
    let (mut app, borders) = queue_ring_probe();
    app.press_key("ctrl+u").unwrap();
    app.wait_for("id:queue-row >> nth=6")
        .expect("seven upcoming rows primed");

    // Queue(7) is the last upcoming row.
    for _ in 0..7 {
        app.press_key("down").unwrap();
    }
    let last = app.screen().id("id:queue-row >> nth=6").unwrap();
    assert_eq!(top_border(&borders, last), expected_ring);

    app.press_key("delete").unwrap();
    app.wait_for_gone("id:queue-row >> nth=6", Duration::from_secs(2))
        .expect("the last upcoming row is removed");
    let sink = Arc::clone(&borders);
    app.wait_until(
        "the cursor clamps to the new last row",
        Duration::from_secs(3),
        move |screen| {
            screen
                .id("id:queue-row >> nth=5")
                .is_ok_and(|id| top_border(&sink, id) == expected_ring)
        },
    )
    .unwrap();
}

#[test]
fn delete_under_shuffle_keeps_the_visible_rows_truthful_immediately() {
    let mut app = Headless::start(shuffle_queue_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:/queue-keys state=Playing shuffle=true .* upnext=6/")
        .expect("the shuffled session primed");
    app.press_key("ctrl+u").unwrap();
    app.wait_for("id:queue-row >> nth=3").unwrap();

    let titles = queue_probe_titles();
    let before = queue_order(app.screen(), "id:queue-panel", &titles);
    assert_eq!(before.len(), 7, "current plus six shuffled upcoming rows");

    for _ in 0..3 {
        app.press_key("down").unwrap();
    }
    let removed = before[3].clone();
    let below = before[4].clone();
    app.press_key("delete").unwrap();

    let expected: Vec<String> = before
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != 3)
        .map(|(_, title)| title.clone())
        .collect();
    let wait_titles = titles.clone();
    app.wait_until(
        "the shuffled window shows the order the queue holds after the removal",
        Duration::from_secs(3),
        move |screen| queue_order(screen, "id:queue-panel", &wait_titles) == expected,
    )
    .unwrap();

    let after = queue_order(app.screen(), "id:queue-panel", &titles);
    assert_eq!(
        after[3], below,
        "the row that was below the delete is the focused row immediately"
    );
    assert!(
        !after.contains(&removed),
        "the removed track is gone from the visible window"
    );
}

#[test]
fn the_pinned_current_row_refuses_promote_and_remove() {
    let mut app = Headless::start(queue_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for(
        "text:/queue-keys state=Playing shuffle=false current=/music/probe/000.wav upnext=7/",
    )
    .expect("the queue projection primed its current and upcoming window");
    app.press_key("ctrl+u").unwrap();
    app.wait_for("id:queue-row >> nth=0").unwrap();

    let titles = queue_probe_titles();
    let before = queue_order(app.screen(), "id:queue-panel", &titles);
    app.press_key("enter").unwrap();
    app.press_key("space").unwrap();
    app.press_key("delete").unwrap();
    app.press_key("backspace").unwrap();
    std::thread::sleep(Duration::from_millis(300));

    assert_eq!(
        queue_order(app.screen(), "id:queue-panel", &titles),
        before,
        "the pinned row takes no promote or remove"
    );
    app.wait_for("text:/queue-keys state=Playing/")
        .expect("Space on the pinned row never falls through to global play/pause");
}

/// The remove control rests invisible until its row is hovered or it holds
/// focus itself. Direct Tab focus must reveal the control and its reserved
/// ring; group focus alone does not cover it.
#[test]
fn tab_focus_reveals_the_queue_remove_control_and_its_ring() {
    let expected = ring_color(riff_gui_theme::Palette::dark());
    let (mut app, borders) = queue_ring_probe();

    app.press_key("ctrl+u").unwrap();
    app.wait_for("id:queue-row >> nth=2").unwrap();
    let remove = "id:queue-panel >> id:queue-row >> nth=2 >> id:queue-remove";
    assert_eq!(
        app.screen().view_style(remove).unwrap().unwrap().opacity,
        0.0,
        "the remove control rests invisible"
    );

    let focused = tab_until_ring(&mut app, &borders, remove, expected);
    assert_eq!(
        top_border(&borders, focused),
        expected,
        "direct Tab focus paints the remove control's ring"
    );
    app.wait_until(
        "direct focus reveals the remove control",
        Duration::from_secs(2),
        move |screen| {
            screen
                .view_style(remove)
                .ok()
                .flatten()
                .is_some_and(|style| style.opacity > 0.9)
        },
    )
    .unwrap();
}

#[test]
fn the_queue_clear_control_rings_and_clears_only_upcoming() {
    let expected = ring_color(riff_gui_theme::Palette::dark());
    let (mut app, borders) = queue_ring_probe();

    app.press_key("ctrl+u").unwrap();
    app.wait_for("id:queue-clear").unwrap();
    app.wait_for("id:queue-row >> nth=5").unwrap();
    app.wait_for("text:Clear upcoming").unwrap();

    tab_until_ring(&mut app, &borders, "id:queue-clear", expected);
    app.press_key("enter").unwrap();
    app.wait_for("id:queue-clear-confirm")
        .expect("Enter on the Clear control arms the confirmation band");
    app.press("id:queue-clear-confirm").unwrap();

    app.wait_for_gone("id:queue-row", Duration::from_secs(2))
        .expect("Clear upcoming drops every upcoming row");
    app.wait_for("id:queue-current")
        .expect("the pinned current track survives the clear");
    app.wait_for("text:/queue-keys state=Playing/")
        .expect("clearing upcoming never stops playback");
}

/// Clear asks with the scoped count, Cancel keeps every upcoming row, and
/// Escape disarms the band without closing the panel (F8). Confirm clears
/// only the upcoming portion; the current keeps playing.
#[test]
fn queue_clear_asks_for_confirmation_with_the_scoped_count() {
    let mut app = Headless::start(queue_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for(
        "text:/queue-keys state=Playing shuffle=false current=/music/probe/000.wav upnext=7/",
    )
    .expect("the queue projection primed its current and upcoming window");
    app.press("id:queue-toggle").unwrap();
    app.wait_for("id:queue-row >> nth=5").unwrap();

    let titles = queue_probe_titles();
    let before = queue_order(app.screen(), "id:queue-panel", &titles);
    assert_eq!(before.len(), 8, "the pinned row plus seven upcoming rows");

    app.press("id:queue-clear").unwrap();
    app.wait_for("id:queue-clear-confirm")
        .expect("the first Clear press only arms the band");
    app.wait_for("text:Clear 7 upcoming?")
        .expect("the band names the scoped count");
    assert_eq!(
        queue_order(app.screen(), "id:queue-panel", &titles),
        before,
        "arming clears nothing"
    );

    app.press("id:queue-clear-cancel").unwrap();
    app.wait_for_gone("id:queue-clear-confirm", Duration::from_secs(2))
        .expect("Cancel disarms the band");
    assert_eq!(
        queue_order(app.screen(), "id:queue-panel", &titles),
        before,
        "Cancel preserves every upcoming row"
    );

    app.press("id:queue-clear").unwrap();
    app.wait_for("id:queue-clear-confirm").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:queue-clear-confirm", Duration::from_secs(2))
        .expect("Escape disarms the band before the panel closes");
    app.wait_for("id:queue-panel")
        .expect("the panel stays open after the disarm");
    assert_eq!(
        queue_order(app.screen(), "id:queue-panel", &titles),
        before,
        "the disarmed band cleared nothing"
    );

    app.press("id:queue-clear").unwrap();
    app.wait_for("id:queue-clear-confirm").unwrap();
    app.press("id:queue-clear-confirm").unwrap();
    app.wait_for_gone("id:queue-row", Duration::from_secs(2))
        .expect("Confirm drops every upcoming row");
    app.wait_for("id:queue-current")
        .expect("the pinned current track survives the clear");
    app.wait_for(
        "text:/queue-keys state=Playing shuffle=false current=/music/probe/000.wav upnext=0/",
    )
    .expect("Confirm never stops playback");
}

#[test]
fn escape_closes_up_next_and_lands_the_cursor_on_the_queue_toggle() {
    let expected = ring_color(riff_gui_theme::Palette::dark());
    let (mut app, borders) = queue_ring_probe();

    app.press_key("ctrl+u").unwrap();
    app.wait_for("id:queue-panel").unwrap();
    app.wait_for("id:queue-current").unwrap();

    app.press_key("escape").unwrap();
    app.wait_for_gone("id:queue-panel", Duration::from_secs(2))
        .expect("Escape closes Up Next");
    let toggle = app.screen().id("id:queue-toggle").unwrap();
    assert_eq!(
        top_border(&borders, toggle),
        expected,
        "Escape returns the cursor to the queue toggle"
    );

    app.press_key("enter").unwrap();
    app.wait_for("id:queue-panel")
        .expect("the next Enter on the toggle reopens Up Next");
    app.wait_for("id:queue-current").unwrap();
    let current = app.screen().id("id:queue-current").unwrap();
    assert_eq!(
        top_border(&borders, current),
        expected,
        "a keyboard open focuses the pinned row again"
    );
}

#[test]
fn now_playing_inline_queue_rows_focus_and_take_the_row_verbs() {
    let expected = ring_color(riff_gui_theme::Palette::dark());
    let (mut app, borders) = queue_ring_probe();

    app.press("id:now-playing-toggle").unwrap();
    app.wait_for("id:now-playing").unwrap();
    app.wait_for("id:now-playing-up-next >> id:queue-row >> nth=0")
        .expect("the inline block primed");

    app.press_key("ctrl+u").unwrap();
    app.wait_for("id:now-playing-up-next >> id:queue-current")
        .unwrap();
    let current = app
        .screen()
        .id("id:now-playing-up-next >> id:queue-current")
        .unwrap();
    assert_eq!(
        top_border(&borders, current),
        expected,
        "Ctrl+U focuses the inline pinned row on Now Playing"
    );
    app.press_key("down").unwrap();
    let first = app
        .screen()
        .id("id:now-playing-up-next >> id:queue-row >> nth=0")
        .unwrap();
    assert_eq!(
        top_border(&borders, first),
        expected,
        "Down steps onto the inline first upcoming row"
    );

    let scope = "id:now-playing-up-next";
    let titles = queue_probe_titles();
    let before = queue_order(app.screen(), scope, &titles);
    assert_eq!(before.len(), 8);

    // Queue(2): the second upcoming row. Shift+Enter promotes it to play
    // next.
    app.press_key("down").unwrap();
    let promoted = before[2].clone();
    app.press_key("shift+enter").unwrap();
    let expected_order = vec![
        before[0].clone(),
        promoted,
        before[1].clone(),
        before[3].clone(),
        before[4].clone(),
        before[5].clone(),
        before[6].clone(),
        before[7].clone(),
    ];
    let wait_titles = titles.clone();
    app.wait_until(
        "the inline row promotes to play next",
        Duration::from_secs(3),
        move |screen| queue_order(screen, scope, &wait_titles) == expected_order,
    )
    .unwrap();

    // The cursor stayed on Queue(2), now the track that was third. Delete
    // removes it and the next row takes its place.
    let after_promote = queue_order(app.screen(), scope, &titles);
    let removed = after_promote[2].clone();
    app.press_key("delete").unwrap();
    let expected_after_delete: Vec<String> = after_promote
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != 2)
        .map(|(_, title)| title.clone())
        .collect();
    let wait_titles = titles.clone();
    app.wait_until(
        "the inline window drops the focused row",
        Duration::from_secs(3),
        move |screen| queue_order(screen, scope, &wait_titles) == expected_after_delete,
    )
    .unwrap();
    app.wait_for_gone(
        &format!("{scope} >> label:{removed}"),
        Duration::from_secs(2),
    )
    .unwrap();

    // Escape on Now Playing is still ticket 07's close layer: the queue
    // layer declines there, so the enlarged view closes.
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:now-playing", Duration::from_secs(2))
        .expect("Escape closes Now Playing");
    app.wait_for("id:track-list")
        .expect("the Library listing is back");
}

// --- The shortcut sheet and the keyboard contract (ticket 10) ---------------

/// The title bar's question-mark control opens the same sheet as F1, from
/// its pointer press and from the chrome cursor alike.
#[test]
fn the_title_bar_shortcuts_button_opens_the_sheet() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    app.press("id:shortcuts-open").unwrap();
    app.wait_for("id:shortcut-sheet")
        .expect("the title bar's question-mark control opens the shortcut sheet");
    app.press("id:shortcut-sheet-close").unwrap();
    app.wait_for_gone("id:shortcut-sheet", Duration::from_secs(2))
        .unwrap();

    step_to_chrome(&mut app, 10);
    app.press_key("enter").unwrap();
    app.wait_for("id:shortcut-sheet")
        .expect("Enter on the Shortcuts chrome slot opens the sheet");
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:shortcut-sheet", Duration::from_secs(2))
        .unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("id:shortcut-sheet")
        .expect("the cursor stays on the Shortcuts slot after dismissal");
}

/// F1 opens the reference from anywhere: the groups, a representative slice
/// of the implemented keys, and the focus starting on Close. Escape closes
/// it again.
#[test]
fn f1_opens_the_shortcut_sheet_with_every_group_and_close_focused() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    app.press_key("f1").unwrap();
    app.wait_for("id:shortcut-sheet")
        .expect("F1 opens the shortcut sheet");

    let close = app.screen().id("id:shortcut-sheet-close").unwrap();
    app.wait_until(
        "the sheet's Close control takes the keyboard focus",
        Duration::from_secs(3),
        move |screen| {
            screen
                .commands()
                .iter()
                .any(|(id, command)| *id == close && *command == Command::Focus)
        },
    )
    .expect("focus starts inside the sheet, on Close");

    // The six groups, in their documented order, and the keys the merged
    // handlers really bind. The sheet's rows are the one source of truth.
    for marker in [
        "text:Global",
        "text:Transport",
        "text:Navigation",
        "text:Lists",
        "text:Queue",
        "text:Forms",
        "text:Ctrl+K",
        "text:Ctrl+U",
        "text:F1",
        "text:/^[?]$/",
        "text:Ctrl+Enter",
        "text:Shift+F10",
    ] {
        app.wait_for(&format!("id:shortcut-sheet >> {marker}"))
            .unwrap_or_else(|error| panic!("the sheet lists {marker}: {error}"));
    }

    app.press_key("escape").unwrap();
    app.wait_for_gone("id:shortcut-sheet", Duration::from_secs(2))
        .expect("Escape dismisses the sheet");
}

/// `?` opens the sheet from a listing, but typing `?` in the search field
/// types a question mark instead — the Auto gate the ticket asks for.
#[test]
fn shift_slash_opens_the_sheet_but_types_a_question_mark_in_a_field() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();

    app.press_key("shift+/").unwrap();
    app.wait_for("id:shortcut-sheet")
        .expect("`?` opens the shortcut sheet");
    app.press("id:shortcut-sheet-close").unwrap();
    app.wait_for_gone("id:shortcut-sheet", Duration::from_secs(2))
        .expect("Close dismisses the sheet");

    // A focused field owns `?`: it must reach the input, not the sheet.
    app.press_key("ctrl+k").unwrap();
    app.wait_for("id:search").unwrap();
    app.press_key("shift+/").unwrap();
    assert_eq!(
        app.screen().input_text("id:search").unwrap(),
        Some("?"),
        "the field takes the typed question mark"
    );
    assert!(
        app.screen().id("id:shortcut-sheet").is_err(),
        "typing ? in a field must not open the sheet"
    );
}

/// The sheet's keys are the handlers' keys: close the sheet, `Ctrl+K`
/// focuses search, `Ctrl+U` opens Up Next, and F1 opens the sheet again.
/// The opener's logical cursor survives, so the next Enter acts on the same
/// chrome slot that opened it.
#[test]
fn the_sheet_keys_match_the_handlers_and_the_opener_cursor_returns() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    // The Search chrome slot opens the sheet, so the next Enter should reach
    // the field after the sheet closes.
    step_to_chrome(&mut app, 0);
    app.press_key("f1").unwrap();
    app.wait_for("id:shortcut-sheet").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:shortcut-sheet", Duration::from_secs(2))
        .unwrap();

    app.clear_commands();
    app.press_key("enter").unwrap();
    let search = app.screen().id("id:search").unwrap();
    app.wait_until(
        "Enter after the sheet acts on the opener's Search slot",
        Duration::from_secs(3),
        move |screen| {
            screen
                .commands()
                .iter()
                .any(|(id, command)| *id == search && *command == Command::Focus)
        },
    )
    .expect("the opener's chrome cursor and Enter action survive the sheet");

    // The same keys the sheet lists drive the real handlers.
    app.press_key("ctrl+k").unwrap();
    app.wait_for("id:search").unwrap();
    // F1 fires even over a focused field, where `?` types instead.
    app.press_key("f1").unwrap();
    app.wait_for("id:shortcut-sheet").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:shortcut-sheet", Duration::from_secs(2))
        .unwrap();

    app.press_key("ctrl+u").unwrap();
    app.wait_for("id:queue-panel")
        .expect("Ctrl+U opens Up Next");

    app.press_key("f1").unwrap();
    app.wait_for("id:shortcut-sheet")
        .expect("F1 reopens the sheet over Up Next");
    app.press("id:shortcut-sheet-close").unwrap();
    app.wait_for_gone("id:shortcut-sheet", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:queue-panel")
        .expect("closing the sheet leaves the queue panel alone");
}

/// F1 is a window-level layer: it opens over Now Playing as it does over the
/// listing, and closing the sheet leaves the enlarged view where it was.
#[test]
fn f1_opens_over_now_playing_and_returns_to_it() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    open_now_playing_from_the_keyboard(&mut app);

    app.press_key("f1").unwrap();
    app.wait_for("id:shortcut-sheet").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:shortcut-sheet", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:now-playing")
        .expect("closing the sheet leaves Now Playing open");
}

fn browse_desktop_manual() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<BrowseProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    config
}

/// The center of one laid-out node, selected by test id.
fn center_of(app: &Headless, selector: &str) -> (f32, f32) {
    let id = app
        .screen()
        .id(selector)
        .unwrap_or_else(|error| panic!("`{selector}` resolves: {error}"));
    let node = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.id == id)
        .unwrap_or_else(|| panic!("`{selector}` is laid out"));
    (
        node.bounds.origin.x.0 + node.bounds.size.width.0 / 2.0,
        node.bounds.origin.y.0 + node.bounds.size.height.0 / 2.0,
    )
}

#[test]
fn switching_library_sections_shows_a_loading_spinner_until_the_rows_land() {
    let mut app = Headless::start(browse_desktop_manual()).unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("id:track-row").unwrap();

    app.press("id:nav-artists").unwrap();
    assert_eq!(
        app.screen().count("text:No artists yet").unwrap(),
        0,
        "the empty state must not show before the read lands"
    );
    assert_eq!(
        app.screen().count("id:loading-spinner").unwrap(),
        1,
        "the stage shows a loading spinner while its rows are read"
    );
    let spinner = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some("loading-spinner"))
        .expect("the spinner is laid out");
    assert!(!spinner.hidden);
    assert!(spinner.bounds.size.width.0 > 0.0);
    assert!(spinner.bounds.size.height.0 > 0.0);
    let (list_x, list_y) = center_of(&app, "id:entity-list");
    let (spinner_x, spinner_y) = center_of(&app, "id:loading-state");
    assert!((spinner_x - list_x).abs() < 1.0);
    assert!((spinner_y - list_y).abs() < 1.0);

    app.run_for(Duration::from_millis(20)).unwrap();
    app.wait_for("id:column-artists >> label:Paper Lanterns")
        .unwrap();
    assert_eq!(
        app.screen().count("id:loading-spinner").unwrap(),
        0,
        "the spinner goes when the rows arrive"
    );

    // A drill that adds a column only loads that column: the parent stays
    // on screen with its rows while the new one waits.
    app.press("id:column-artists >> id:entity-row >> nth=0")
        .unwrap();
    assert_eq!(
        app.screen()
            .count("id:column-artist-albums >> id:loading-spinner")
            .unwrap(),
        1,
        "the new drill column shows the spinner"
    );
    assert_eq!(
        app.screen().count("text:No albums yet").unwrap(),
        0,
        "the new drill column does not flash its empty state"
    );
    assert_eq!(
        app.screen()
            .count("id:column-artists >> id:loading-spinner")
            .unwrap(),
        0,
        "the loaded parent column keeps its rows"
    );
    app.run_for(Duration::from_millis(20)).unwrap();
    app.wait_for("id:column-artist-albums >> label:Neon Tide")
        .unwrap();

    // The flat stage has the same gap between mount and count read.
    app.press("id:nav-all-tracks").unwrap();
    assert_eq!(
        app.screen().count("text:No tracks yet").unwrap(),
        0,
        "the flat stage does not flash its empty state"
    );
    assert_eq!(
        app.screen()
            .count("id:track-list >> id:loading-spinner")
            .unwrap(),
        1,
        "the flat stage shows the spinner while its total is read"
    );
    app.run_for(Duration::from_millis(20)).unwrap();
    app.wait_for("id:track-row").unwrap();
    assert_eq!(
        app.screen()
            .count("id:track-list >> id:loading-spinner")
            .unwrap(),
        0,
        "the flat spinner goes with its rows"
    );
}

// --- Properties (ticket 05) -------------------------------------------------

/// The right rail defaults to Properties. The pane starts folded, sits in
/// flow left of the rail, and the tab or Ctrl+I toggles it without changing
/// the tab's raised band or visible label.
#[test]
fn the_properties_rail_tab_is_always_selected_and_toggles_the_pane() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:right-rail").unwrap();
    app.wait_for("role:tab[Properties]").unwrap();
    assert_eq!(
        app.screen().count("id:inspector").unwrap(),
        0,
        "Properties starts folded"
    );
    assert!(
        app.screen().selected("id:rail-tab-properties").unwrap(),
        "Properties is selected by default"
    );
    assert_eq!(
        app.screen()
            .count("id:rail-tab-properties >> text:Properties")
            .unwrap(),
        1,
        "the active tab shows its vertical label even folded"
    );
    let folded_style = app
        .screen()
        .view_style("id:rail-tab-properties")
        .unwrap()
        .expect("the tab paints a band");
    assert!(
        folded_style.background_color.is_some(),
        "the folded tab keeps its raised band"
    );

    let rail = app.screen().id("id:right-rail").unwrap();
    let stage = app.screen().id("id:library-stage").unwrap();
    let rail_bounds = bounds_of(&app, rail);
    let folded_stage = bounds_of(&app, stage);
    assert_eq!(size_of(rail_bounds).0, 40.0, "the right rail is 40 px wide");
    assert!(
        (folded_stage.2 - rail_bounds.0).abs() < 1.5,
        "the stage ends at the right rail's left edge"
    );

    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector").unwrap();
    assert!(
        app.screen().selected("id:rail-tab-properties").unwrap(),
        "the tab stays selected when the pane opens"
    );
    assert_eq!(
        app.screen()
            .count("id:rail-tab-properties >> text:Properties")
            .unwrap(),
        1
    );
    let pane = bounds_of(&app, app.screen().id("id:inspector").unwrap());
    let open_stage = bounds_of(&app, app.screen().id("id:library-stage").unwrap());
    let rail_bounds = bounds_of(&app, app.screen().id("id:right-rail").unwrap());
    assert_eq!(size_of(pane).0, 300.0, "the pane is 300 px wide");
    assert!(
        (open_stage.2 - pane.0).abs() < 1.5,
        "the open pane narrows the stage in flow rather than overlaying it"
    );
    assert!(
        (pane.2 - rail_bounds.0).abs() < 1.5,
        "the pane sits left of the right rail"
    );
    assert!(
        folded_stage.2 - open_stage.2 >= 299.0,
        "opening the pane takes 300 px from the stage"
    );

    app.press("id:rail-tab-properties").unwrap();
    app.wait_for_gone("id:inspector", Duration::from_secs(2))
        .unwrap();
    assert!(
        app.screen().selected("id:rail-tab-properties").unwrap(),
        "the tab keeps its selected state when folded"
    );
    assert_eq!(
        app.screen()
            .count("id:rail-tab-properties >> text:Properties")
            .unwrap(),
        1
    );

    app.press_key("ctrl+i").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.press_key("ctrl+i").unwrap();
    app.wait_for_gone("id:inspector", Duration::from_secs(2))
        .expect("Ctrl+I toggles the pane");
}

/// Selection updates an open Properties pane only: neither a track row nor
/// an entity row opens a folded pane, and selecting another row in place
/// swaps the readout.
#[test]
fn selection_updates_an_open_pane_and_never_opens_a_folded_one() {
    let mut app = start_browse();
    app.wait_for("text:Neon One").unwrap();
    app.press("id:track-row >> nth=0").unwrap();
    assert_eq!(
        app.screen().count("id:inspector").unwrap(),
        0,
        "a folded Properties pane is not opened by a track selection"
    );
    open_properties(&mut app);
    app.wait_for("id:inspector >> text:Neon One")
        .expect("the open pane shows the selected track");
    app.wait_for("id:inspector >> text:TRACK").unwrap();
    app.press("id:track-row >> nth=1").unwrap();
    app.wait_for("id:inspector >> text:Neon Two")
        .expect("the open pane follows the next selection");

    app.press_key("ctrl+i").unwrap();
    app.wait_for_gone("id:inspector", Duration::from_secs(2))
        .unwrap();
    app.press("id:track-row >> nth=0").unwrap();
    assert_eq!(
        app.screen().count("id:inspector").unwrap(),
        0,
        "a row press never reopens the folded pane"
    );

    app.press("id:nav-artists").unwrap();
    app.wait_for("id:column-artists >> id:entity-row").unwrap();
    app.press("id:column-artists >> id:entity-row >> nth=0")
        .unwrap();
    assert_eq!(
        app.screen().count("id:inspector").unwrap(),
        0,
        "an entity selection does not open the folded pane"
    );
    open_properties(&mut app);
    app.wait_for("id:inspector >> text:Paper Lanterns")
        .expect("the open pane shows the selected artist");
    app.wait_for("id:inspector >> text:ARTIST").unwrap();
}

/// Escape ignores a placeholder-only Properties pane; an open readout is
/// closed by Escape after the tag editor layer, and the close control folds
/// the pane with the same persisted state.
#[test]
fn escape_closes_only_a_properties_pane_showing_a_readout() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector-placeholder").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for("id:inspector").unwrap();
    assert_eq!(
        app.screen().count("id:inspector").unwrap(),
        1,
        "Escape leaves a placeholder-only Properties pane open"
    );

    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:inspector >> text:Probe 000").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:inspector", Duration::from_secs(2))
        .expect("Escape closes a readout-bearing Properties pane");
}

/// Folding Properties while a tag edit is open, or closing it through the
/// header, cancels the editor with the pane's established behaviour.
#[test]
fn folding_or_closing_properties_during_a_tag_edit_cancels_the_editor() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-row").unwrap();
    open_properties(&mut app);
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-editor").unwrap();
    app.press("id:inspector-close").unwrap();
    app.wait_for_gone("id:tag-editor", Duration::from_secs(2))
        .expect("the header close cancels the open tag edit");
    app.wait_for_gone("id:inspector", Duration::from_secs(2))
        .expect("the header close folds the pane");

    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-editor").unwrap();
    app.press("id:rail-tab-properties").unwrap();
    app.wait_for_gone("id:tag-editor", Duration::from_secs(2))
        .expect("folding the pane cancels the open tag edit");
    app.wait_for_gone("id:inspector", Duration::from_secs(2))
        .expect("the rail tab folds the pane");
}

/// Properties restores open from the hydrated scalar before first paint and
/// every tab/Ctrl+I toggle commits through the frame-end Preferences diff.
#[test]
fn properties_open_restores_before_first_paint_and_commits_toggles() {
    let mut config = EngineConfig::new(crate::windowed_root::<ShellPropertiesOpenProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:shell").unwrap();
    app.wait_for("id:inspector")
        .expect("a saved open Properties pane shows before the first paint settles");
    app.wait_for("id:inspector-placeholder").unwrap();
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:tool-layout library,smart_lists,playlists library true true properties")
        .expect("the restored row stays open");

    app.press("id:rail-tab-properties").unwrap();
    app.wait_for_gone("id:inspector", Duration::from_secs(2))
        .unwrap();
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for(
        "text:tool-layout library,smart_lists,playlists,duplicates,flagged,settings library true false properties",
    )
    .expect("folding through the tab commits properties_open false");

    app.press_key("ctrl+i").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for(
        "text:tool-layout library,smart_lists,playlists,duplicates,flagged,settings library true true properties",
    )
    .expect("Ctrl+I commits properties_open true");
}

/// The shortcut sheet names Properties and the removed Details control;
/// closing via the header exposes the `Close Properties` accessible name.
#[test]
fn properties_copy_replaces_inspector_and_details_in_the_sheet() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    let texts = app.screen().texts().join("\n");
    assert!(
        !texts.contains("Details"),
        "no user-facing Details copy remains on screen"
    );
    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector-close").unwrap();
    app.wait_for("label:Close Properties").unwrap();
    app.press_key("f1").unwrap();
    app.wait_for("id:shortcut-sheet").unwrap();
    app.wait_for("id:shortcut-sheet >> text:Show or hide Properties")
        .expect("the shortcut sheet's Ctrl+I copy names Properties");
    let sheet = app.screen().texts().join("\n");
    assert!(
        !sheet.contains("inspector"),
        "the sheet carries no retired inspector copy"
    );
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:shortcut-sheet", Duration::from_secs(2))
        .unwrap();
}

/// The right rail shows both tabs with the shared tool-tab anatomy mirrored
/// from the left: titles read top-to-bottom with the glyph above them, always
/// visible, a raised band on the active tab, a quiet inactive tab,
/// Tablist/Tab roles with selected state and accessible names, and no
/// reordering.
#[test]
fn the_right_rail_shows_both_tabs_with_shared_anatomy_and_order() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:right-rail").unwrap();
    app.wait_for("role:tablist[Right tools]").unwrap();
    app.wait_for("role:tab[Properties]").unwrap();
    app.wait_for("role:tab[Fidelity]").unwrap();
    assert!(app.screen().selected("id:rail-tab-properties").unwrap());
    assert!(!app.screen().selected("id:rail-tab-fidelity").unwrap());
    assert_eq!(
        app.screen()
            .count("id:rail-tab-properties >> text:Properties")
            .unwrap(),
        1,
        "the Properties label shows while folded"
    );
    assert_eq!(
        app.screen()
            .count("id:rail-tab-fidelity >> text:Fidelity")
            .unwrap(),
        1,
        "the inactive Fidelity label shows too"
    );
    assert_eq!(app.screen().count("id:inspector").unwrap_or(0), 0);
    assert_eq!(app.screen().count("id:fidelity-pane").unwrap_or(0), 0);

    let properties_y = rail_tab_y(&app, "rail-tab-properties");
    let fidelity_y = rail_tab_y(&app, "rail-tab-fidelity");
    assert!(
        properties_y < fidelity_y,
        "fixed order: Properties above Fidelity"
    );

    for (tab_id, label) in [
        ("rail-tab-properties", "Properties"),
        ("rail-tab-fidelity", "Fidelity"),
    ] {
        let bounds = bounds_of(&app, app.screen().id(&format!("id:{tab_id}")).unwrap());
        assert_eq!(
            size_of(bounds).0,
            32.0,
            "{tab_id} keeps the 32 px tool-tab width"
        );
        let expected = content_tab_height(&app, tab_id, label);
        let height = size_of(bounds).1;
        assert!(
            (height - expected).abs() < 0.5,
            "{tab_id} is content-sized: {height} px vs {expected} px"
        );
        let (glyph, slot) = tab_glyph_and_label_box(&app, tab_id, label);
        assert!(
            glyph.3 <= slot.1 + 0.5,
            "{tab_id}: the glyph sits above the top-to-bottom label square ({glyph:?} vs {slot:?})"
        );
    }

    let active = app
        .screen()
        .view_style("id:rail-tab-properties")
        .unwrap()
        .unwrap();
    let quiet = app
        .screen()
        .view_style("id:rail-tab-fidelity")
        .unwrap()
        .unwrap();
    assert!(
        active.background_color.is_some(),
        "the active tab wears the raised band"
    );
    assert_ne!(
        quiet.background_color, active.background_color,
        "the inactive tab stays quiet"
    );

    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    assert!(app.screen().selected("id:rail-tab-fidelity").unwrap());
    assert!(!app.screen().selected("id:rail-tab-properties").unwrap());
    let active = app
        .screen()
        .view_style("id:rail-tab-fidelity")
        .unwrap()
        .unwrap();
    let quiet = app
        .screen()
        .view_style("id:rail-tab-properties")
        .unwrap()
        .unwrap();
    assert!(active.background_color.is_some());
    assert_ne!(quiet.background_color, active.background_color);
    assert!(
        rail_tab_y(&app, "rail-tab-properties") < rail_tab_y(&app, "rail-tab-fidelity"),
        "activating Fidelity never reorders the right rail"
    );
    assert_eq!(
        app.screen()
            .count("id:rail-tab-properties >> text:Properties")
            .unwrap(),
        1
    );
    assert_eq!(
        app.screen()
            .count("id:rail-tab-fidelity >> text:Fidelity")
            .unwrap(),
        1
    );
}

/// The active right tab toggles the shared pane; the inactive tab switches
/// content and opens a folded pane. The pane stays a fixed 300 px in-flow
/// column beside the stage for both tabs.
#[test]
fn right_tab_activation_toggles_switches_and_opens_the_shared_pane() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();

    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.press("id:rail-tab-properties").unwrap();
    app.wait_for_gone("id:inspector", Duration::from_secs(2))
        .unwrap();

    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    assert!(app.screen().selected("id:rail-tab-fidelity").unwrap());
    assert_eq!(app.screen().count("id:inspector").unwrap_or(0), 0);
    let stage = bounds_of(&app, app.screen().id("id:library-stage").unwrap());
    let pane = bounds_of(&app, app.screen().id("id:fidelity-pane").unwrap());
    let rail = bounds_of(&app, app.screen().id("id:right-rail").unwrap());
    assert!(
        (pane.2 - pane.0 - 300.0).abs() < 0.5,
        "the Fidelity pane keeps the fixed 300 px width"
    );
    assert!(
        (stage.2 - pane.0).abs() < 1.5,
        "the Fidelity pane sits in flow right of the stage"
    );
    assert!(
        (pane.2 - rail.0).abs() < 1.5,
        "the Fidelity pane sits left of the right rail"
    );

    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for_gone("id:fidelity-pane", Duration::from_secs(2))
        .unwrap();
    assert!(app.screen().selected("id:rail-tab-fidelity").unwrap());
    assert_eq!(app.screen().count("id:inspector").unwrap_or(0), 0);

    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector").unwrap();
    assert!(app.screen().selected("id:rail-tab-properties").unwrap());

    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    assert_eq!(app.screen().count("id:inspector").unwrap_or(0), 0);
    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector").unwrap();
    assert_eq!(app.screen().count("id:fidelity-pane").unwrap_or(0), 0);
}

/// Switching right tabs leaves the left tab, stage and selection untouched;
/// selection changes never open a folded right pane or switch the active
/// right tab.
#[test]
fn right_tab_switches_leave_the_left_side_and_selection_untouched() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("text:Probe 000").unwrap();
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("text:Probe 000").unwrap();

    // Fidelity active folded: selection changes neither open the pane nor
    // switch the right tab.
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for_gone("id:fidelity-pane", Duration::from_secs(2))
        .unwrap();
    assert!(app.screen().selected("id:rail-tab-fidelity").unwrap());

    app.press("id:track-row >> nth=1").unwrap();
    app.wait_for("text:Probe 001").unwrap();
    assert_eq!(
        app.screen().count("id:fidelity-pane").unwrap_or(0),
        0,
        "a selection never opens folded Fidelity"
    );
    assert_eq!(
        app.screen().count("id:inspector").unwrap_or(0),
        0,
        "a selection never opens folded Properties"
    );
    assert!(app.screen().selected("id:rail-tab-fidelity").unwrap());
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    app.wait_for("id:track-list").unwrap();

    // Open Fidelity follows the selection in place without switching tabs.
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.press("id:track-row >> nth=2").unwrap();
    app.wait_for("text:Probe 002").unwrap();
    assert_eq!(app.screen().count("id:fidelity-pane").unwrap(), 1);
    assert!(app.screen().selected("id:rail-tab-fidelity").unwrap());

    // Switching to Properties keeps the same left tab, stage and selection.
    app.press("id:rail-tab-properties").unwrap();
    app.wait_for("id:inspector >> text:Probe 002").unwrap();
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    assert_eq!(app.screen().count("id:fidelity-pane").unwrap_or(0), 0);
    app.wait_for("id:track-list").unwrap();
    assert!(
        app.screen()
            .view_style("id:track-row >> nth=2")
            .unwrap()
            .is_some_and(|style| style.background_color.is_some()),
        "the selected track row keeps its band"
    );

    // Switching right tabs on another left tab keeps that left tab and stage.
    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-list-stage").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    assert!(app.screen().selected("id:rail-tab-smart-lists").unwrap());
    app.wait_for("id:smart-list-stage").unwrap();
    assert!(app.screen().selected("id:rail-tab-fidelity").unwrap());
}

/// Ctrl+I names Properties: with Properties active it toggles the shared
/// pane; with Fidelity active it activates Properties and opens the pane.
#[test]
fn ctrl_i_names_properties_from_either_tab() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();

    app.press_key("ctrl+i").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.press_key("ctrl+i").unwrap();
    app.wait_for_gone("id:inspector", Duration::from_secs(2))
        .unwrap();

    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.press_key("ctrl+i").unwrap();
    app.wait_for("id:inspector").unwrap();
    assert!(app.screen().selected("id:rail-tab-properties").unwrap());
    assert_eq!(app.screen().count("id:fidelity-pane").unwrap_or(0), 0);

    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for_gone("id:fidelity-pane", Duration::from_secs(2))
        .unwrap();
    assert!(app.screen().selected("id:rail-tab-fidelity").unwrap());
    app.press_key("ctrl+i").unwrap();
    app.wait_for("id:inspector").unwrap();
    assert!(app.screen().selected("id:rail-tab-properties").unwrap());
    assert_eq!(app.screen().count("id:fidelity-pane").unwrap_or(0), 0);
}

/// The Fidelity pane mounts on every screen and shows the standard
/// `Select track` placeholder with no Track selected and on unsupported
/// views; a selected Track on a supported view reaches the report body seam.
#[test]
fn fidelity_pane_shows_the_placeholder_and_close_folds_persisted_pane() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.wait_for("id:fidelity-header >> text:FIDELITY").unwrap();
    let header = bounds_of(&app, app.screen().id("id:fidelity-header").unwrap());
    assert!(
        ((header.3 - header.1) - riff_gui_theme::tokens::PROPERTIES_HEADER_H).abs() < 0.5,
        "the Fidelity header keeps the Properties header height"
    );
    assert_eq!(
        text_of(&app, "id:fidelity-placeholder"),
        "Select track",
        "the standard placeholder copy"
    );
    let close = app.screen().id("id:fidelity-close").unwrap();
    let close_size = size_of(bounds_of(&app, close));
    assert!(
        (close_size.0 - 24.0).abs() < 0.5 && (close_size.1 - 24.0).abs() < 0.5,
        "the close control is 24 px square: {close_size:?}"
    );
    app.wait_for("label:Close Fidelity").unwrap();

    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for_gone("id:fidelity-placeholder", Duration::from_secs(2))
        .unwrap();
    assert_eq!(app.screen().count("id:fidelity-pane").unwrap(), 1);

    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.wait_for("id:fidelity-placeholder").unwrap();

    app.press("id:now-playing-toggle").unwrap();
    app.wait_for("id:now-playing").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.wait_for("id:fidelity-placeholder").unwrap();
    app.press("id:now-playing-close").unwrap();
    app.wait_for_gone("id:now-playing", Duration::from_secs(2))
        .unwrap();

    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.press("id:smart-list-create").unwrap();
    app.wait_for("id:smart-editor").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.wait_for("id:fidelity-placeholder").unwrap();

    app.press("id:fidelity-close").unwrap();
    app.wait_for_gone("id:fidelity-pane", Duration::from_secs(2))
        .unwrap();
    assert!(
        app.screen().selected("id:rail-tab-fidelity").unwrap(),
        "folding through the close keeps Fidelity active"
    );
}

/// An entity selection is not a Track, so Fidelity shows the placeholder
/// while the pane stays open and folded state untouched.
#[test]
fn fidelity_pane_shows_placeholder_for_an_entity_selection() {
    let mut app = start_browse();
    app.wait_for("text:Neon One").unwrap();
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-placeholder").unwrap();
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for_gone("id:fidelity-placeholder", Duration::from_secs(2))
        .unwrap();

    app.press("id:nav-artists").unwrap();
    app.wait_for("id:column-artists >> id:entity-row").unwrap();
    app.press("id:column-artists >> id:entity-row >> nth=0")
        .unwrap();
    app.wait_for("id:fidelity-placeholder").unwrap();
    assert_eq!(
        app.screen().count("id:fidelity-pane").unwrap(),
        1,
        "an entity selection never folds the pane"
    );
    assert!(app.screen().selected("id:rail-tab-fidelity").unwrap());
}

/// Escape leaves a placeholder-only Fidelity pane open; Properties readouts
/// still fold at the same layer.
#[test]
fn escape_leaves_a_placeholder_fidelity_pane_open() {
    let mut app = Headless::start(list_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-placeholder").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    assert_eq!(
        app.screen().count("id:fidelity-pane").unwrap(),
        1,
        "Escape never folds a placeholder-only Fidelity pane"
    );
    assert!(app.screen().selected("id:rail-tab-fidelity").unwrap());
}

/// Both tabs persist through the frame-end Preferences diff and an unknown
/// stored right-tab id falls back to Properties before first paint.
#[test]
fn right_tab_layout_defaults_persists_and_restores_before_first_paint() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:right-rail").unwrap();
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for(
        "text:tool-layout library,smart_lists,playlists,duplicates,flagged,settings library true false properties",
    )
    .expect("a fresh store is Properties with the right pane folded");

    app.press("id:rail-tab-fidelity").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for(
        "text:tool-layout library,smart_lists,playlists,duplicates,flagged,settings library true true fidelity",
    )
    .expect("switching to Fidelity persists the tab and the shared open flag");

    app.press("id:fidelity-close").unwrap();
    app.wait_for_gone("id:fidelity-pane", Duration::from_secs(2))
        .unwrap();
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for(
        "text:tool-layout library,smart_lists,playlists,duplicates,flagged,settings library true false fidelity",
    )
    .expect("the close folds through the same persisted open flag");

    app.press_key("ctrl+i").unwrap();
    app.wait_for("id:inspector").unwrap();
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for(
        "text:tool-layout library,smart_lists,playlists,duplicates,flagged,settings library true true properties",
    )
    .expect("Ctrl+I from Fidelity activates Properties and persists");

    // A fresh mount restoring Fidelity open shows Fidelity before first paint.
    let mut config = EngineConfig::new(crate::windowed_root::<ShellFidelityOpenProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    let mut restored = Headless::start(config).unwrap();
    restored.wait_for("id:shell").unwrap();
    restored
        .wait_for("id:fidelity-pane")
        .expect("the saved Fidelity pane shows before the first paint settles");
    assert!(restored.screen().selected("id:rail-tab-fidelity").unwrap());
    assert!(
        !restored
            .screen()
            .selected("id:rail-tab-properties")
            .unwrap()
    );
    assert_eq!(restored.screen().count("id:inspector").unwrap_or(0), 0);
    restored.wait_for("id:fidelity-placeholder").unwrap();
    restored.press("id:read-store").unwrap();
    restored.press("id:read-store").unwrap();
    restored
        .wait_for("text:tool-layout library,smart_lists,playlists library true true fidelity")
        .expect("the restored layout row stays untouched");

    // A fresh mount restoring Fidelity folded keeps the pane closed.
    let mut config = EngineConfig::new(crate::windowed_root::<ShellFidelityFoldedProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    let mut folded = Headless::start(config).unwrap();
    folded.wait_for("id:shell").unwrap();
    folded.wait_for("id:rail-tab-fidelity").unwrap();
    assert!(folded.screen().selected("id:rail-tab-fidelity").unwrap());
    assert_eq!(folded.screen().count("id:fidelity-pane").unwrap_or(0), 0);
    assert_eq!(folded.screen().count("id:inspector").unwrap_or(0), 0);

    // An unknown stored id falls back to Properties before first paint.
    let mut config = EngineConfig::new(crate::windowed_root::<ShellUnknownRightToolProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    let mut fallback = Headless::start(config).unwrap();
    fallback.wait_for("id:shell").unwrap();
    fallback.wait_for("id:inspector").unwrap();
    assert!(
        fallback
            .screen()
            .selected("id:rail-tab-properties")
            .unwrap()
    );
    assert!(!fallback.screen().selected("id:rail-tab-fidelity").unwrap());
    assert_eq!(fallback.screen().count("id:fidelity-pane").unwrap_or(0), 0);
    fallback.press("id:read-store").unwrap();
    fallback.press("id:read-store").unwrap();
    fallback
        .wait_for("text:tool-layout library,smart_lists,playlists library true true future_tab")
        .expect("falling back to Properties leaves the stored id untouched");
}

/// Traversal extends to both right-rail tabs: Right from the stage rings
/// Properties, Up/Down walk and wrap Properties and Fidelity, Enter/Space
/// follow the activation rules, Alt+Down does not reorder the rail, and Left
/// returns to the stage.
#[test]
fn right_rail_traversal_walks_both_tabs_and_returns_to_the_stage() {
    let (mut app, borders) = ring_probe();
    let ring = ring_color(riff_gui_theme::Palette::dark());
    focus_browse_stage(&mut app);

    app.press_key("right").unwrap();
    let properties = app.screen().id("id:rail-tab-properties").unwrap();
    assert_eq!(
        top_border(&borders, properties),
        ring,
        "Right from the stage rings the Properties tab"
    );
    app.press_key("down").unwrap();
    let fidelity = app.screen().id("id:rail-tab-fidelity").unwrap();
    assert_eq!(
        top_border(&borders, fidelity),
        ring,
        "Down walks to the Fidelity tab"
    );
    assert_ne!(
        top_border(&borders, properties),
        ring,
        "only the focused right tab rings"
    );
    app.press_key("down").unwrap();
    assert_eq!(
        top_border(&borders, properties),
        ring,
        "Down wraps from Fidelity to Properties"
    );
    app.press_key("up").unwrap();
    assert_eq!(
        top_border(&borders, fidelity),
        ring,
        "Up wraps from Properties to Fidelity"
    );

    app.press_key("enter").unwrap();
    app.wait_for("id:fidelity-pane")
        .expect("Enter on the focused Fidelity tab opens the pane");
    assert!(app.screen().selected("id:rail-tab-fidelity").unwrap());
    app.press_key("space").unwrap();
    app.wait_for_gone("id:fidelity-pane", Duration::from_secs(2))
        .expect("Space on the active Fidelity tab folds the pane");
    app.press_key("space").unwrap();
    app.wait_for("id:fidelity-pane")
        .expect("Space on the folded active tab opens it again");

    app.press_key("alt+down").unwrap();
    app.wait_for("id:fidelity-pane").unwrap();
    let properties_y = rail_tab_y(&app, "rail-tab-properties");
    let fidelity_y = rail_tab_y(&app, "rail-tab-fidelity");
    assert!(
        properties_y < fidelity_y,
        "Alt+Down never reorders the right rail"
    );

    app.press_key("left").unwrap();
    assert_ne!(
        top_border(&borders, fidelity),
        ring,
        "Left from Fidelity releases the right rail"
    );
    let stage_row = app
        .screen()
        .id("id:track-list >> id:track-row >> nth=1")
        .unwrap();
    assert_eq!(
        top_border(&borders, stage_row),
        ring,
        "Left from the Fidelity tab returns to the stage"
    );
    app.press_key("space").unwrap();
    app.wait_until(
        "Space selects the stage row the cursor returned to",
        Duration::from_secs(2),
        |screen| {
            screen
                .view_style("id:track-list >> id:track-row >> nth=1")
                .ok()
                .flatten()
                .is_some_and(|style| style.background_color.is_some())
        },
    )
    .expect("the row under the returned cursor is selected");
}

/// The About page's action opens the same reference, so the contract is
/// discoverable without knowing F1 in advance.
#[test]
fn about_links_to_the_shortcut_sheet() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings").unwrap();
    app.press("id:settings-page-about").unwrap();
    app.wait_for("id:about-shortcuts").unwrap();
    app.press("id:about-shortcuts").unwrap();
    app.wait_for("id:shortcut-sheet")
        .expect("the About action opens the sheet");
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:shortcut-sheet", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:settings-about")
        .expect("closing the sheet leaves Settings where it was");
}

/// The Settings pane carries the six pages as icon-and-label rows with no
/// heading and no inner rail; selecting a row switches the stage page in
/// place and the page is remembered for the session.
#[test]
fn the_settings_pane_lists_six_pages_and_switches_them_in_place() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:library-pane").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings").unwrap();
    app.wait_for("id:settings-pane").unwrap();
    app.wait_for("role:tablist[Settings pages]")
        .expect("the Settings pane exposes a Tablist");
    app.wait_for("role:tab[Playback]")
        .expect("each Settings page is a Tab with its label");

    assert!(app.screen().selected("id:rail-tab-settings").unwrap());
    assert_eq!(app.screen().count("id:settings-nav").unwrap_or(0), 0);
    assert_eq!(app.screen().count("id:settings-back").unwrap_or(0), 0);
    assert_eq!(
        app.screen()
            .count("id:settings-pane >> text:SETTINGS")
            .unwrap_or(0),
        0,
        "the pane has no repeated SETTINGS heading"
    );
    let (pane_left, _, pane_right, _) =
        bounds_of(&app, app.screen().id("id:settings-pane").unwrap());
    assert_eq!(
        pane_right - pane_left,
        280.0,
        "the Settings pane is the shared 280 px left pane"
    );
    for id in [
        "settings-page-library",
        "settings-page-playback",
        "settings-page-appearance",
        "settings-page-language",
        "settings-page-advanced",
        "settings-page-about",
    ] {
        app.wait_for(&format!("id:settings-pane >> id:{id}"))
            .unwrap_or_else(|_| panic!("{id} sits in the Settings pane"));
    }
    assert!(app.screen().selected("id:settings-page-library").unwrap());
    assert!(!app.screen().selected("id:settings-page-playback").unwrap());
    assert!(
        app.screen()
            .view_style("id:settings-page-library")
            .unwrap()
            .is_some_and(|style| style.background_color.is_some()),
        "the selected page row paints its raised band"
    );

    app.press("id:settings-page-appearance").unwrap();
    app.wait_for("id:settings-appearance").unwrap();
    assert_eq!(
        text_of(&app, "id:settings-title"),
        "Appearance",
        "the stage title follows the selected page"
    );
    assert!(
        app.screen()
            .selected("id:settings-page-appearance")
            .unwrap()
    );
    assert!(!app.screen().selected("id:settings-page-library").unwrap());
    assert_eq!(app.screen().count("id:settings-back").unwrap_or(0), 0);
    assert_eq!(app.screen().count("id:settings-nav").unwrap_or(0), 0);

    app.press("id:rail-tab-library").unwrap();
    app.wait_for("id:track-list").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-appearance")
        .expect("the Settings page is remembered for the session");
    assert!(
        app.screen()
            .selected("id:settings-page-appearance")
            .unwrap()
    );
}

/// Clicking the active Settings tab only folds or unfolds its pane and keeps
/// the Settings stage; Escape returns to the previous tab without changing
/// the pane's folded state.
#[test]
fn the_settings_tab_folds_only_its_pane_and_escape_returns_to_the_previous_tab() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:library-pane").unwrap();
    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.wait_for("id:smart-list-stage").unwrap();

    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app.wait_for("id:settings-pane").unwrap();

    app.press("id:rail-tab-settings").unwrap();
    app.wait_for_gone("id:settings-pane", Duration::from_secs(2))
        .expect("the active Settings tab folds its pane");
    app.wait_for("id:settings-library")
        .expect("folding keeps the Settings stage");
    assert!(app.screen().selected("id:rail-tab-settings").unwrap());
    app.wait_for("id:rail-tab-settings >> text:Settings")
        .expect("the folded active tab keeps its label");

    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-pane").unwrap();
    app.press_key("ctrl+b").unwrap();
    app.wait_for_gone("id:settings-pane", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:settings-library").unwrap();

    app.press_key("escape").unwrap();
    app.wait_for_gone("id:settings", Duration::from_secs(2))
        .expect("Escape leaves Settings");
    app.wait_for("id:smart-list-stage")
        .expect("Escape returns to the previously active tab");
    assert!(app.screen().selected("id:rail-tab-smart-lists").unwrap());
    assert_eq!(
        app.screen().count("id:smart-lists-pane").unwrap_or(0),
        0,
        "Escape leaves the pane folded as Settings left it"
    );
    app.press_key("ctrl+b").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
}

/// Empty-library settings actions activate the Settings tab with its pane
/// open on the Library page.
#[test]
fn the_empty_library_settings_action_opens_the_settings_tab_on_library() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:empty-open-library-settings").unwrap();
    app.press("id:empty-open-library-settings").unwrap();
    app.wait_for("id:settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app.wait_for("id:settings-pane").unwrap();
    assert!(app.screen().selected("id:rail-tab-settings").unwrap());
    assert!(app.screen().selected("id:settings-page-library").unwrap());
    assert_eq!(app.screen().count("id:settings-back").unwrap_or(0), 0);
    assert_eq!(app.screen().count("id:settings-nav").unwrap_or(0), 0);
}

/// A restored Settings tab shows the Settings stage on the Library page with
/// the pane open; Now Playing over Settings returns to Settings and a tab
/// switch exits it.
#[test]
fn the_persisted_active_settings_tab_restores_its_stage_and_library_page() {
    let mut config = EngineConfig::new(crate::windowed_root::<ShellToolLayoutSettingsProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:shell").unwrap();
    app.wait_for("id:settings").unwrap();
    app.wait_for("id:settings-pane").unwrap();
    app.wait_for("id:settings-library").unwrap();
    assert!(app.screen().selected("id:rail-tab-settings").unwrap());
    assert!(app.screen().selected("id:settings-page-library").unwrap());
    assert!(
        !app.screen()
            .selected("id:settings-page-appearance")
            .unwrap()
    );
    app.press("id:read-session").unwrap();
    app.wait_for("text:/session Settings/")
        .expect("the restored active Settings tab synchronizes the session view mode");

    app.press("id:now-playing-toggle").unwrap();
    app.wait_for("id:now-playing").unwrap();
    assert!(
        app.screen().selected("id:rail-tab-settings").unwrap(),
        "Now Playing keeps the Settings tab selected"
    );
    app.wait_for("id:settings-pane").unwrap();
    app.press("id:now-playing-close").unwrap();
    app.wait_for_gone("id:now-playing", Duration::from_secs(2))
        .unwrap();
    app.wait_for("id:settings-library")
        .expect("closing Now Playing returns to the Settings stage");
    assert!(app.screen().selected("id:rail-tab-settings").unwrap());
    assert!(app.screen().selected("id:settings-page-library").unwrap());

    app.press("id:now-playing-toggle").unwrap();
    app.wait_for("id:now-playing").unwrap();
    app.press("id:rail-tab-library").unwrap();
    app.wait_for_gone("id:now-playing", Duration::from_secs(2))
        .expect("activating another tab exits Now Playing");
    app.wait_for("id:track-list").unwrap();
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    app.press("id:read-session").unwrap();
    app.wait_for("text:/session Library/").unwrap();
}

/// A restored folded Settings tab still restores the Settings stage on its
/// Library page without mounting the folded pane.
#[test]
fn the_persisted_folded_settings_tab_still_restores_the_settings_stage() {
    let mut config =
        EngineConfig::new(crate::windowed_root::<ShellToolLayoutSettingsFoldedProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:shell").unwrap();
    app.wait_for("id:settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    assert!(app.screen().selected("id:rail-tab-settings").unwrap());
    assert_eq!(
        app.screen().count("id:settings-pane").unwrap_or(0),
        0,
        "the stored folded pane stays folded"
    );
    assert_eq!(
        text_of(&app, "id:settings-title"),
        "Library",
        "the Settings stage opens on the default Library page"
    );
    app.press("id:read-session").unwrap();
    app.wait_for("text:/session Settings/").unwrap();
}

// --- Left-rail reorder (ticket 06) -----------------------------------------

const DEFAULT_RAIL: [&str; 6] = [
    "rail-tab-library",
    "rail-tab-smart-lists",
    "rail-tab-playlists",
    "rail-tab-duplicates",
    "rail-tab-flagged-tracks",
    "rail-tab-settings",
];

fn layout_box(app: &Headless, test_id: &str) -> (f32, f32, f32, f32) {
    let raw = test_id.strip_prefix("id:").unwrap_or(test_id);
    let nodes = app.screen().layout_nodes();
    let node = nodes
        .iter()
        .find(|node| node.test_id.as_deref() == Some(raw))
        .unwrap_or_else(|| panic!("`{test_id}` is laid out"));
    let origin = node.bounds.origin;
    (
        origin.x.0,
        origin.y.0,
        origin.x.0 + node.bounds.size.width.0,
        origin.y.0 + node.bounds.size.height.0,
    )
}

fn rail_center(app: &Headless, test_id: &str) -> (f32, f32) {
    let (left, top, right, bottom) = layout_box(app, test_id);
    ((left + right) / 2.0, (top + bottom) / 2.0)
}

fn gap_y(app: &Headless, order: &[&str], gap: usize) -> f32 {
    if gap == 0 {
        layout_box(app, order[0]).1 - 2.0
    } else if gap == order.len() {
        layout_box(app, order[order.len() - 1]).3 + 2.0
    } else {
        (layout_box(app, order[gap - 1]).3 + layout_box(app, order[gap]).1) / 2.0
    }
}

fn drag_and_hold_to(app: &mut Headless, test_id: &str, x: f32, y: f32) {
    let (cx, cy) = rail_center(app, test_id);
    app.drag_and_hold(
        test_id,
        point(px(x - cx), px(y - cy)),
        DragOptions::default(),
    )
    .unwrap();
}

fn wait_rail_order(app: &mut Headless, order: &[&str]) {
    let expected: Vec<String> = order.iter().map(|id| (*id).to_owned()).collect();
    app.wait_until(
        &format!("the rail shows {order:?} top to bottom"),
        Duration::from_secs(2),
        move |screen| {
            let nodes = screen.layout_nodes();
            let mut tops = Vec::with_capacity(expected.len());
            for id in &expected {
                let Some(node) = nodes
                    .iter()
                    .find(|node| node.test_id.as_deref() == Some(id.as_str()))
                else {
                    return false;
                };
                tops.push(node.bounds.origin.y.0);
            }
            tops.windows(2).all(|pair| pair[0] < pair[1])
        },
    )
    .unwrap_or_else(|error| panic!("the rail never showed {order:?}: {error}"));
}

fn assert_rail_order(app: &Headless, order: &[&str]) {
    let tops: Vec<f32> = order.iter().map(|id| layout_box(app, id).1).collect();
    assert!(
        tops.windows(2).all(|pair| pair[0] < pair[1]),
        "the rail is in {order:?} top to bottom: {tops:?}"
    );
}

type CursorMap = Arc<Mutex<HashMap<NodeId, Cursor>>>;

fn cursor_observer(app: &mut Headless) -> CursorMap {
    let cursors: CursorMap = Arc::new(Mutex::new(HashMap::new()));
    let sink = Arc::clone(&cursors);
    app.observe(move |_step, batch| {
        let mut map = sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for item in &batch.items {
            if let MountItem::ViewStyle { id, style } = item {
                map.insert(*id, style.cursor);
            }
        }
    });
    cursors
}

fn observed_cursor(cursors: &CursorMap, id: NodeId) -> Option<Cursor> {
    cursors
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&id)
        .copied()
}

fn actions_ready() -> Headless {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("id:track-row").unwrap();
    app.wait_for("id:library-pane").unwrap();
    app
}

/// Press movement below the 4-point slop remains a click and activates the
/// tab; past the slop the tab is picked up with the raised band, Grabbing
/// cursor and insertion mark, and no activation, fold or stage switch happens.
#[test]
fn short_drags_click_while_past_slop_picks_up_without_activating() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("id:library-pane").unwrap();
    let cursors = cursor_observer(&mut app);
    let smart = app.screen().id("id:rail-tab-smart-lists").unwrap();
    app.hover("id:rail-tab-smart-lists").unwrap();
    app.wait_until(
        "the resting tab shows the Grab cursor on hover",
        Duration::from_secs(2),
        |_| observed_cursor(&cursors, smart) == Some(Cursor::Grab),
    )
    .unwrap();

    // Three points stays a click: the inactive tab switches in one action.
    app.drag(
        "id:rail-tab-smart-lists",
        point(px(0.0), px(3.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("id:smart-lists-pane")
        .expect("a sub-slop press still activates the tab");
    assert!(app.screen().selected("id:rail-tab-smart-lists").unwrap());
    assert_rail_order(&app, &DEFAULT_RAIL);

    // Five points is past the 4-point slop even though it stays inside the
    // tab: the drag claims the pointer and no activation happens.
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("id:library-pane").unwrap();
    app.drag(
        "id:rail-tab-playlists",
        point(px(0.0), px(5.0)),
        DragOptions::default(),
    )
    .unwrap();
    assert!(
        app.screen().selected("id:rail-tab-library").unwrap(),
        "a drag past the slop never activates the tab"
    );
    assert!(app.screen().matches("id:library-pane").unwrap());
    assert_eq!(app.screen().count("id:playlists-pane").unwrap_or(0), 0);
    assert_rail_order(&app, &DEFAULT_RAIL);

    // Past the slop an inactive tab is picked up; the Library tab stays
    // active, open and on its stage, and the picked tab stays raised.
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:track-list").unwrap();
    app.wait_for("id:library-pane").unwrap();
    app.wait_for("id:rail-tab-playlists").unwrap();
    let cursors = cursor_observer(&mut app);
    let playlists = app.screen().id("id:rail-tab-playlists").unwrap();
    let target = gap_y(&app, &DEFAULT_RAIL, 3);
    drag_and_hold_to(&mut app, "id:rail-tab-playlists", 20.0, target);
    app.wait_for("id:rail-insertion-mark").unwrap();
    assert!(
        app.screen()
            .view_style("id:rail-tab-playlists")
            .unwrap()
            .is_some_and(|style| style.background_color.is_some()),
        "the picked-up tab wears the raised band"
    );
    assert!(
        app.screen()
            .view_style("id:rail-tab-library")
            .unwrap()
            .is_some_and(|style| style.background_color.is_some()),
        "the active tab keeps its raised band"
    );
    assert!(
        app.screen()
            .view_style("id:rail-tab-settings")
            .unwrap()
            .is_none_or(|style| style.background_color.is_none()),
        "another resting tab stays at rest"
    );
    app.wait_until(
        "the picked-up tab shows the Grabbing cursor",
        Duration::from_secs(2),
        |_| observed_cursor(&cursors, playlists) == Some(Cursor::Grabbing),
    )
    .unwrap();
    assert!(
        app.screen().selected("id:rail-tab-library").unwrap(),
        "a drag never switches the active tab"
    );
    assert!(
        app.screen().matches("id:library-pane").unwrap(),
        "a drag never folds the active pane"
    );
    assert_eq!(
        app.screen().count("id:playlists-pane").unwrap_or(0),
        0,
        "a drag never opens the dragged tab's pane"
    );
    assert!(
        app.screen().matches("id:track-list").unwrap(),
        "a drag never changes the stage"
    );

    let rail = layout_box(&app, "left-rail");
    let mark = layout_box(&app, "rail-insertion-mark");
    let playlists_box = layout_box(&app, "rail-tab-playlists");
    let duplicates_box = layout_box(&app, "rail-tab-duplicates");
    assert!(
        (mark.0 - (rail.0 + 4.0)).abs() < 0.5 && (mark.2 - mark.0 - 32.0).abs() < 0.5,
        "the insertion bar is inset 4 px from the rail edges: {mark:?} in {rail:?}"
    );
    assert!(
        (mark.3 - mark.1 - 2.0).abs() < 0.5,
        "the insertion bar is 2 px tall: {mark:?}"
    );
    assert!(
        mark.1 >= playlists_box.3 && mark.3 <= duplicates_box.1,
        "the bar sits inside the computed gap between the measured tabs: {mark:?} {playlists_box:?} {duplicates_box:?}"
    );

    app.drop_held().unwrap();
    app.wait_for_gone("id:rail-insertion-mark", Duration::from_secs(2))
        .unwrap();
    assert!(
        app.screen()
            .view_style("id:rail-tab-playlists")
            .unwrap()
            .is_none_or(|style| style.background_color.is_none()),
        "the picked band drops on release"
    );
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    assert!(app.screen().matches("id:library-pane").unwrap());
    assert!(app.screen().matches("id:track-list").unwrap());
    assert_rail_order(&app, &DEFAULT_RAIL);
    assert!(
        app.screen()
            .view_style("id:rail-tab-library")
            .unwrap()
            .is_some_and(|style| style.background_color.is_some()),
        "the active tab's band is intact"
    );
    app.wait_until(
        "the resting cursor returns to Grab after the drag",
        Duration::from_secs(2),
        |_| observed_cursor(&cursors, playlists) == Some(Cursor::Grab),
    )
    .unwrap();
}

/// A sub-slop motion on the active tab still folds it; a past-slop drag of a
/// folded active tab keeps the pane folded and the stage unchanged.
#[test]
fn small_drag_on_the_active_tab_folds_and_a_drag_keeps_it_folded() {
    let mut app = actions_ready();
    app.drag(
        "id:rail-tab-library",
        point(px(0.0), px(2.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for_gone("id:library-pane", Duration::from_secs(2))
        .expect("movement under the slop remains a click and folds the active tab");
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    assert!(app.screen().matches("id:track-list").unwrap());

    let target = gap_y(&app, &DEFAULT_RAIL, 2);
    drag_and_hold_to(&mut app, "id:rail-tab-library", 20.0, target);
    app.wait_for("id:rail-insertion-mark").unwrap();
    assert!(
        !app.screen().matches("id:library-pane").unwrap(),
        "a drag never unfolds the active pane"
    );
    app.drop_held().unwrap();
    app.wait_for_gone("id:rail-insertion-mark", Duration::from_secs(2))
        .unwrap();
    let expected = [
        "rail-tab-smart-lists",
        "rail-tab-library",
        "rail-tab-playlists",
        "rail-tab-duplicates",
        "rail-tab-flagged-tracks",
        "rail-tab-settings",
    ];
    wait_rail_order(&mut app, &expected);
    assert!(
        !app.screen().matches("id:library-pane").unwrap(),
        "the folded pane stays folded across the reorder"
    );
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    assert!(app.screen().matches("id:track-list").unwrap());
}

/// Dragging commits at the top, middle and end gaps computed from measured
/// tab boxes, all content-sized around their always-visible titles.
#[test]
fn pointer_drag_commits_top_middle_and_end_orders() {
    // Top: Settings to before the first tab.
    let mut app = actions_ready();
    let active_height =
        layout_box(&app, "rail-tab-library").3 - layout_box(&app, "rail-tab-library").1;
    let target = gap_y(&app, &DEFAULT_RAIL, 0);
    drag_and_hold_to(&mut app, "rail-tab-settings", 20.0, target);
    app.wait_for("id:rail-insertion-mark").unwrap();
    let rail = layout_box(&app, "left-rail");
    let mark = layout_box(&app, "rail-insertion-mark");
    let first = layout_box(&app, DEFAULT_RAIL[0]);
    assert!(
        (mark.0 - (rail.0 + 4.0)).abs() < 0.5
            && (mark.2 - mark.0 - 32.0).abs() < 0.5
            && (mark.3 - mark.1 - 2.0).abs() < 0.5,
        "the top insertion bar is 32 x 2 inset 4 px: {mark:?} in {rail:?}"
    );
    assert!(
        mark.3 <= first.1 + 0.5,
        "the before-first bar sits above the first measured tab: {mark:?} {first:?}"
    );
    app.drop_held().unwrap();
    app.wait_for_gone("id:rail-insertion-mark", Duration::from_secs(2))
        .unwrap();
    let top = [
        "rail-tab-settings",
        "rail-tab-library",
        "rail-tab-smart-lists",
        "rail-tab-playlists",
        "rail-tab-duplicates",
        "rail-tab-flagged-tracks",
    ];
    wait_rail_order(&mut app, &top);
    let settings_height = content_tab_height(&app, "rail-tab-settings", "Settings");
    assert!(
        ((layout_box(&app, "rail-tab-settings").3 - layout_box(&app, "rail-tab-settings").1)
            - settings_height)
            .abs()
            < 0.5,
        "an inactive titled tab keeps its content-driven height wherever it moves"
    );
    assert_eq!(
        layout_box(&app, "rail-tab-library").3 - layout_box(&app, "rail-tab-library").1,
        active_height,
        "the active tab keeps its content-driven height wherever it moves"
    );
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    assert!(app.screen().matches("id:library-pane").unwrap());
    assert!(app.screen().matches("id:track-list").unwrap());

    // Middle: the active Library tab between Smart Lists and Playlists.
    let mut app = actions_ready();
    let target = gap_y(&app, &DEFAULT_RAIL, 2);
    drag_and_hold_to(&mut app, "rail-tab-library", 20.0, target);
    app.wait_for("id:rail-insertion-mark").unwrap();
    let mark = layout_box(&app, "rail-insertion-mark");
    let before = layout_box(&app, "rail-tab-smart-lists");
    let after = layout_box(&app, "rail-tab-playlists");
    assert!(
        mark.1 >= before.3 && mark.3 <= after.1,
        "the middle bar sits in the measured gap between Smart Lists and Playlists: {mark:?} {before:?} {after:?}"
    );
    app.drop_held().unwrap();
    app.wait_for_gone("id:rail-insertion-mark", Duration::from_secs(2))
        .unwrap();
    let middle = [
        "rail-tab-smart-lists",
        "rail-tab-library",
        "rail-tab-playlists",
        "rail-tab-duplicates",
        "rail-tab-flagged-tracks",
        "rail-tab-settings",
    ];
    wait_rail_order(&mut app, &middle);
    assert_eq!(
        layout_box(&app, "rail-tab-library").3 - layout_box(&app, "rail-tab-library").1,
        active_height
    );
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    assert!(app.screen().matches("id:library-pane").unwrap());
    assert!(app.screen().matches("id:track-list").unwrap());

    // End: Smart Lists after the last tab.
    let mut app = actions_ready();
    let target = gap_y(&app, &DEFAULT_RAIL, 6);
    drag_and_hold_to(&mut app, "rail-tab-smart-lists", 20.0, target);
    app.wait_for("id:rail-insertion-mark").unwrap();
    let mark = layout_box(&app, "rail-insertion-mark");
    let last = layout_box(&app, "rail-tab-settings");
    assert!(
        mark.1 >= last.3 - 0.5,
        "the after-last bar sits below the last measured tab: {mark:?} {last:?}"
    );
    app.drop_held().unwrap();
    app.wait_for_gone("id:rail-insertion-mark", Duration::from_secs(2))
        .unwrap();
    let end = [
        "rail-tab-library",
        "rail-tab-playlists",
        "rail-tab-duplicates",
        "rail-tab-flagged-tracks",
        "rail-tab-settings",
        "rail-tab-smart-lists",
    ];
    wait_rail_order(&mut app, &end);
    let smart_lists_height = content_tab_height(&app, "rail-tab-smart-lists", "Smart Lists");
    assert!(
        ((layout_box(&app, "rail-tab-smart-lists").3 - layout_box(&app, "rail-tab-smart-lists").1)
            - smart_lists_height)
            .abs()
            < 0.5
    );
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    assert!(app.screen().matches("id:library-pane").unwrap());
    assert!(app.screen().matches("id:track-list").unwrap());
}

/// Releases on the right rail, in the stage, or above the rail commit nothing
/// and leave no store write; the active tab, pane and stage stay put.
#[test]
fn drops_outside_the_left_rail_or_on_the_right_rail_commit_nothing() {
    let mut app = Headless::start(desktop()).unwrap();
    app.wait_for("id:library-pane").unwrap();
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:commits 1").unwrap();

    let right = layout_box(&app, "right-rail");
    drag_and_hold_to(
        &mut app,
        "rail-tab-smart-lists",
        (right.0 + right.2) / 2.0,
        300.0,
    );
    app.wait_for("id:rail-insertion-mark").unwrap();
    app.drop_held().unwrap();
    app.wait_for_gone("id:rail-insertion-mark", Duration::from_secs(2))
        .unwrap();
    assert_rail_order(&app, &DEFAULT_RAIL);
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    assert!(app.screen().matches("id:library-pane").unwrap());
    assert_eq!(app.screen().count("id:smart-lists-pane").unwrap_or(0), 0);

    // Outside the rail in the stage.
    drag_and_hold_to(&mut app, "rail-tab-playlists", 200.0, 300.0);
    app.wait_for("id:rail-insertion-mark").unwrap();
    app.drop_held().unwrap();
    app.wait_for_gone("id:rail-insertion-mark", Duration::from_secs(2))
        .unwrap();
    assert_rail_order(&app, &DEFAULT_RAIL);
    assert!(app.screen().selected("id:rail-tab-library").unwrap());

    // Above the rail's top edge (in the title bar).
    drag_and_hold_to(&mut app, "rail-tab-duplicates", 20.0, 20.0);
    app.wait_for("id:rail-insertion-mark").unwrap();
    app.drop_held().unwrap();
    app.wait_for_gone("id:rail-insertion-mark", Duration::from_secs(2))
        .unwrap();
    assert_rail_order(&app, &DEFAULT_RAIL);
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    assert!(app.screen().matches("id:library-pane").unwrap());

    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:commits 1")
        .expect("no outside drop writes the settings store");
    app.wait_for(
        "text:tool-layout library,smart_lists,playlists,duplicates,flagged,settings library true false properties",
    )
    .unwrap();
}

/// Escape cancels a live drag before any other Escape layer and restores the
/// order; a responder terminate (touch cancel) does the same.
#[test]
fn escape_and_responder_terminate_cancel_a_drag() {
    let mut app = Headless::start(desktop()).unwrap();
    app.wait_for("id:library-pane").unwrap();
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:commits 1").unwrap();

    let target = gap_y(&app, &DEFAULT_RAIL, 0);
    drag_and_hold_to(&mut app, "rail-tab-playlists", 20.0, target);
    app.wait_for("id:rail-insertion-mark").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:rail-insertion-mark", Duration::from_secs(2))
        .expect("Escape cancels the drag");
    assert!(
        app.screen()
            .view_style("id:rail-tab-playlists")
            .unwrap()
            .is_none_or(|style| style.background_color.is_none()),
        "Escape drops the picked-up band"
    );
    app.drop_held().unwrap();
    assert_rail_order(&app, &DEFAULT_RAIL);
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    assert!(app.screen().matches("id:library-pane").unwrap());
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:commits 1")
        .expect("a cancelled drag never writes the layout row");

    // A cancelled touch (responder terminate) restores the same way.
    drag_and_hold_to(&mut app, "rail-tab-duplicates", 20.0, target);
    app.wait_for("id:rail-insertion-mark").unwrap();
    let cancel = nsh_core::TouchEvent {
        phase: nsh_core::TouchPhase::Cancel,
        timestamp: 0.0,
        points: vec![nsh_core::TouchPoint {
            id: 1,
            target: app.screen().id("id:rail-tab-duplicates").unwrap(),
            path: Vec::new(),
            page: point(px(20.0), px(300.0)),
            location: point(px(10.0), px(10.0)),
            changed: true,
            pointer_type: nsh_core::PointerType::Touch,
            pressure: 0.0,
            tilt_x: 0.0,
            tilt_y: 0.0,
            coalesced: Vec::new(),
            eraser: false,
            barrel: false,
        }],
        activated: None,
        modifiers: Default::default(),
    };
    app.engine().control().dispatch_event(
        nsh_core::ROOT_ID,
        nsh_core::EventKind::Touch,
        nsh_core::EventPayload::Touch(Box::new(cancel)),
    );
    app.wait_until(
        "the terminated responder drops the insertion mark",
        Duration::from_secs(2),
        |screen| screen.id("id:rail-insertion-mark").is_err(),
    )
    .unwrap();
    assert_rail_order(&app, &DEFAULT_RAIL);
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    assert!(app.screen().matches("id:library-pane").unwrap());
    app.drop_held().unwrap();
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:commits 1")
        .expect("a terminated drag never writes the layout row");
}

/// Dragging keeps the traversal cursor on the moved tab and leaves the
/// selected row, active tab, pane and stage untouched.
#[test]
fn a_committed_drag_keeps_cursor_and_selection() {
    let mut app = actions_ready();
    let borders = border_observer(&mut app);
    let ring = ring_color(riff_gui_theme::Palette::dark());
    app.press("id:track-row >> nth=0").unwrap();
    wait_for_selection(&mut app, "id:track-row >> nth=0");

    for _ in 0..12 {
        app.press_key("down").unwrap();
    }
    app.press_key("down").unwrap();
    let smart = app.screen().id("id:rail-tab-smart-lists").unwrap();
    assert_eq!(top_border(&borders, smart), ring);

    let target = gap_y(&app, &DEFAULT_RAIL, 0);
    drag_and_hold_to(&mut app, "rail-tab-smart-lists", 20.0, target);
    app.wait_for("id:rail-insertion-mark").unwrap();
    app.drop_held().unwrap();
    let expected = [
        "rail-tab-smart-lists",
        "rail-tab-library",
        "rail-tab-playlists",
        "rail-tab-duplicates",
        "rail-tab-settings",
    ];
    wait_rail_order(&mut app, &expected);
    let smart = app.screen().id("id:rail-tab-smart-lists").unwrap();
    assert_eq!(
        top_border(&borders, smart),
        ring,
        "the traversal cursor follows the moved tab to its new slot"
    );
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    assert!(app.screen().matches("id:library-pane").unwrap());
    assert!(app.screen().matches("id:track-list").unwrap());
    assert!(
        app.screen()
            .view_style("id:track-row >> nth=0")
            .unwrap()
            .is_some_and(|style| style.background_color.is_some()),
        "the selected row keeps its band across the reorder"
    );
}

/// Alt+Up/Down moves the focused rail tab one slot, keeps the cursor on it,
/// commits the order and leaves active tab, pane and stage unchanged; the
/// boundaries are no-ops and Enter/Space still follow the click rules.
#[test]
fn alt_up_down_reorders_the_focused_rail_tab_and_persists() {
    let mut app = Headless::start(desktop()).unwrap();
    app.wait_for("id:library-pane").unwrap();
    let borders = border_observer(&mut app);
    let ring = ring_color(riff_gui_theme::Palette::dark());
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:commits 1").unwrap();

    for _ in 0..12 {
        app.press_key("down").unwrap();
    }
    let library = app.screen().id("id:rail-tab-library").unwrap();
    assert_eq!(top_border(&borders, library), ring);

    app.press_key("alt+down").unwrap();
    let after_down = [
        "rail-tab-smart-lists",
        "rail-tab-library",
        "rail-tab-playlists",
        "rail-tab-duplicates",
        "rail-tab-flagged-tracks",
        "rail-tab-settings",
    ];
    wait_rail_order(&mut app, &after_down);
    let library = app.screen().id("id:rail-tab-library").unwrap();
    assert_eq!(
        top_border(&borders, library),
        ring,
        "the cursor stays on the moved Library tab"
    );
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    assert!(app.screen().matches("id:library-pane").unwrap());
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:commits 2").unwrap();
    app.wait_for(
        "text:tool-layout smart_lists,library,playlists,duplicates,flagged,settings library true false properties",
    )
    .unwrap();

    app.press_key("alt+up").unwrap();
    wait_rail_order(&mut app, &DEFAULT_RAIL);
    let library = app.screen().id("id:rail-tab-library").unwrap();
    assert_eq!(top_border(&borders, library), ring);
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:commits 3").unwrap();
    app.wait_for(
        "text:tool-layout library,smart_lists,playlists,duplicates,flagged,settings library true false properties",
    )
    .unwrap();

    // Alt+Up at the top is a no-op and writes nothing.
    app.press_key("alt+up").unwrap();
    assert_rail_order(&app, &DEFAULT_RAIL);
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:commits 3")
        .expect("a boundary Alt+Up commits nothing");

    // Move the cursor to Smart Lists and reorder it down one slot.
    app.press_key("down").unwrap();
    let smart = app.screen().id("id:rail-tab-smart-lists").unwrap();
    assert_eq!(top_border(&borders, smart), ring);
    app.press_key("alt+down").unwrap();
    let reordered = [
        "rail-tab-library",
        "rail-tab-playlists",
        "rail-tab-smart-lists",
        "rail-tab-duplicates",
        "rail-tab-flagged-tracks",
        "rail-tab-settings",
    ];
    wait_rail_order(&mut app, &reordered);
    let smart = app.screen().id("id:rail-tab-smart-lists").unwrap();
    assert_eq!(top_border(&borders, smart), ring);
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    assert!(app.screen().matches("id:library-pane").unwrap());
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:commits 4").unwrap();
    app.wait_for(
        "text:tool-layout library,playlists,smart_lists,duplicates,flagged,settings library true false properties",
    )
    .unwrap();

    // Traversal follows the visual order: Up from Smart Lists lands on the
    // Playlists tab now in the slot above it.
    app.press_key("up").unwrap();
    let playlists = app.screen().id("id:rail-tab-playlists").unwrap();
    assert_eq!(top_border(&borders, playlists), ring);
    app.press_key("down").unwrap();
    let smart = app.screen().id("id:rail-tab-smart-lists").unwrap();
    assert_eq!(top_border(&borders, smart), ring);

    // Enter/Space on a rail tab still keeps the click rules.
    app.press_key("space").unwrap();
    app.wait_for("id:smart-lists-pane")
        .expect("Space on the focused tab activates it as a click does");
    assert!(app.screen().selected("id:rail-tab-smart-lists").unwrap());
}

/// A committed drag persists the order through the settings scalar row, and
/// a fresh mount restores it with the active tab and pane state.
#[test]
fn a_committed_drag_persists_and_remounts_the_saved_order() {
    let mut app = Headless::start(desktop()).unwrap();
    app.wait_for("id:library-pane").unwrap();
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:commits 1").unwrap();

    let target = gap_y(&app, &DEFAULT_RAIL, 0);
    drag_and_hold_to(&mut app, "rail-tab-settings", 20.0, target);
    app.wait_for("id:rail-insertion-mark").unwrap();
    assert!(
        app.screen().matches("id:library-pane").unwrap(),
        "dragging Settings does not switch or open its pane"
    );
    app.drop_held().unwrap();
    let expected = [
        "rail-tab-settings",
        "rail-tab-library",
        "rail-tab-smart-lists",
        "rail-tab-playlists",
        "rail-tab-duplicates",
        "rail-tab-flagged-tracks",
    ];
    wait_rail_order(&mut app, &expected);
    assert!(app.screen().selected("id:rail-tab-library").unwrap());
    assert!(app.screen().matches("id:library-pane").unwrap());
    app.press("id:read-store").unwrap();
    app.press("id:read-store").unwrap();
    app.wait_for("text:commits 2")
        .expect("the whole multi-step drag commits the layout once");
    app.wait_for(
        "text:tool-layout settings,library,smart_lists,playlists,duplicates,flagged library true false properties",
    )
    .expect("the reordered ids land in the left-tool-order scalar");

    // A fresh mount over a store seeded with that committed row restores it.
    let mut config = EngineConfig::new(crate::windowed_root::<ShellReorderedToolLayoutProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    let mut remounted = Headless::start(config).unwrap();
    remounted.wait_for("id:shell").unwrap();
    remounted.wait_for("id:rail-tab-settings").unwrap();
    wait_rail_order(&mut remounted, &expected);
    assert!(remounted.screen().selected("id:rail-tab-library").unwrap());
    remounted.wait_for("id:library-pane").unwrap();
    remounted.press("id:read-store").unwrap();
    remounted.press("id:read-store").unwrap();
    remounted
        .wait_for("text:commits 1")
        .expect("a mounted saved layout does not rewrite itself");
    remounted
        .wait_for(
            "text:tool-layout settings,library,smart_lists,playlists,duplicates,flagged library true false properties",
        )
        .unwrap();
}

/// The reordered rail still lays out every tab at the 800x600 floor without
/// clipping any of them out of the window.
#[test]
fn the_reordered_rail_still_fits_800x600() {
    let mut app = actions_ready();
    app.set_viewport(size(px(800.0), px(600.0))).unwrap();
    app.wait_until(
        "the shell lays out at the 800 px floor with all five titled tabs present",
        Duration::from_secs(2),
        |screen| {
            let nodes = screen.layout_nodes();
            let at_floor = nodes.iter().any(|node| {
                node.test_id.as_deref() == Some("shell")
                    && (node.bounds.size.width.0 - 800.0).abs() < 0.5
            });
            let tabs_present = DEFAULT_RAIL.iter().all(|id| {
                nodes
                    .iter()
                    .any(|node| node.test_id.as_deref() == Some(*id))
            });
            at_floor && tabs_present
        },
    )
    .unwrap();
    let target = gap_y(&app, &DEFAULT_RAIL, 0);
    drag_and_hold_to(&mut app, "rail-tab-settings", 20.0, target);
    app.wait_for("id:rail-insertion-mark").unwrap();
    app.drop_held().unwrap();
    let expected = [
        "rail-tab-settings",
        "rail-tab-library",
        "rail-tab-smart-lists",
        "rail-tab-playlists",
        "rail-tab-duplicates",
        "rail-tab-flagged-tracks",
    ];
    wait_rail_order(&mut app, &expected);
    let rail = layout_box(&app, "left-rail");
    for id in expected {
        let tab = layout_box(&app, id);
        // The six-tab rail scrolls itself at the floor, so a tab below the
        // fold sits past the rail's bottom edge; what must hold is that the
        // tab is inside the rail's 40 px column and laid out at all.
        assert!(
            tab.0 >= rail.0 - 0.5 && tab.2 <= rail.2 + 0.5,
            "{id} stays in the rail's column at the 800x600 floor: {tab:?} in {rail:?}"
        );
    }
}

/// The shortcut sheet names the rail-tab reorder on Alt+Up/Down.
#[test]
fn the_shortcut_sheet_names_rail_tab_reorder_on_alt_up_down() {
    let mut app = Headless::start(actions_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app.press_key("f1").unwrap();
    app.wait_for("id:shortcut-sheet").unwrap();
    app.wait_for("id:shortcut-sheet >> text:Move the focused playlist entry or rail tab up")
        .expect("the sheet names the rail-tab Alt+Up reorder");
    app.wait_for("id:shortcut-sheet >> text:Move the focused playlist entry or rail tab down")
        .expect("the sheet names the rail-tab Alt+Down reorder");
    app.press_key("escape").unwrap();
    app.wait_for_gone("id:shortcut-sheet", Duration::from_secs(2))
        .unwrap();
}

/// A restored active Playlists tab resolves its first playlist before the
/// first frame, so launch paints that playlist's stage rather than flashing
/// `No playlists yet` until the pump's sidebar rows arrive.
#[test]
fn the_persisted_active_playlists_tab_restores_its_first_playlist_before_first_paint() {
    let mut config = EngineConfig::new(crate::windowed_root::<ShellToolLayoutProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(800.0));
    config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::now());
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:shell").unwrap();
    assert_eq!(
        app.screen().count("id:playlists-empty-stage").unwrap_or(0),
        0,
        "the restored Playlists tab must not paint the empty stage first"
    );
    assert!(
        app.screen().matches("id:playlist-stage").unwrap(),
        "the first frame mounts the restored playlist stage"
    );
    assert!(app.screen().selected("id:rail-tab-playlists").unwrap());
    app.run_for(Duration::from_millis(40)).unwrap();
    app.wait_for("id:playlist-header >> text:Mix")
        .expect("the seeded first playlist's detail lands on the stage");
}

/// Returning to Settings through the rail clears the page-local transient
/// state: an armed Clear library band and a stale status line do not survive
/// a visit to another tool.
#[test]
fn entering_settings_through_the_rail_clears_the_armed_clear_band_and_status() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:library-pane").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();

    app.press("id:library-add").unwrap();
    app.wait_for("id:settings-status").unwrap();
    app.press("id:library-clear").unwrap();
    app.wait_for("id:library-clear-band").unwrap();

    app.press("id:rail-tab-library").unwrap();
    app.wait_for("id:library-pane").unwrap();
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();
    app.wait_for_gone("id:library-clear-band", Duration::from_secs(2))
        .expect("returning to Settings through the rail clears the armed band");
    assert_eq!(
        app.screen().count("id:settings-status").unwrap_or(0),
        0,
        "the stale status line clears with the band"
    );
}

/// Right from a pane or rail whose stage has no rows still crosses to the
/// right rail; Settings has no stage rows, so the pane row reaches Properties
/// and Left returns to the pane row.
#[test]
fn right_from_a_stageless_settings_pane_reaches_the_right_rail() {
    let (mut app, borders) = ring_probe();
    let ring = ring_color(riff_gui_theme::Palette::dark());
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-library").unwrap();

    // From no cursor: twelve Downs land on the rail's first tab, five more
    // walk to Settings (six tabs: Duplicates → Flagged → Settings).
    for _ in 0..(11 + 1) {
        app.press_key("down").unwrap();
    }
    for _ in 0..5 {
        app.press_key("down").unwrap();
    }
    let settings_tab = app.screen().id("id:rail-tab-settings").unwrap();
    assert_eq!(
        top_border(&borders, settings_tab),
        ring,
        "the cursor lands on the Settings rail tab"
    );

    app.press_key("right").unwrap();
    let library_page = app.screen().id("id:settings-page-library").unwrap();
    assert_eq!(
        top_border(&borders, library_page),
        ring,
        "Right enters the Settings pane's first page row"
    );

    app.press_key("right").unwrap();
    let properties_tab = app.screen().id("id:rail-tab-properties").unwrap();
    assert_eq!(
        top_border(&borders, properties_tab),
        ring,
        "Right from the stageless Settings pane crosses to the right rail"
    );

    app.press_key("left").unwrap();
    assert_eq!(
        top_border(&borders, library_page),
        ring,
        "Left from the right rail returns to the Settings pane row"
    );
}

/// Every tool pane exposes Tablist/Tab semantics: the pane's row group is a
/// Tablist and its rows are Tabs with accessible names and selected state.
#[test]
fn every_tool_pane_exposes_tablist_and_tab_roles() {
    let mut app = Headless::start(toast_desktop()).unwrap();
    app.wait_for("id:library-pane").unwrap();
    app.wait_for("role:tablist[Library rows]").unwrap();
    app.wait_for("role:tab[All Tracks]").unwrap();
    assert!(app.screen().selected("id:nav-all-tracks").unwrap());

    app.press("id:rail-tab-smart-lists").unwrap();
    app.wait_for("id:smart-lists-pane").unwrap();
    app.wait_for("role:tablist[Smart Lists rows]").unwrap();
    app.wait_for("role:tab[Recently Added]").unwrap();
    assert!(app.screen().selected("id:nav-recently-added").unwrap());

    app.press("id:rail-tab-playlists").unwrap();
    app.wait_for("id:playlists-pane").unwrap();
    app.wait_for("role:tablist[Playlists rows]").unwrap();
    app.wait_for("role:tab[Mix]").unwrap();
    assert!(app.screen().selected("id:nav-list-mix").unwrap());

    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-pane").unwrap();
    app.wait_for("role:tablist[Settings pages]").unwrap();
    app.wait_for("role:tab[Playback]").unwrap();
    assert!(app.screen().selected("id:settings-page-library").unwrap());
}

/// Typing in search on the already-landed Library listing filters without
/// asking to discard an open tag draft in Properties; Ctrl+K keeps the same
/// rule.
#[test]
fn search_on_the_landed_library_listing_keeps_an_open_tag_draft_unasked() {
    let mut app = start_browse();
    app.wait_for("text:Neon One").unwrap();
    open_properties(&mut app);
    app.press("id:track-row >> nth=0").unwrap();
    app.wait_for("id:tag-edit-open").unwrap();
    app.press("id:tag-edit-open").unwrap();
    app.wait_for("id:tag-field-5").unwrap();
    app.type_text("id:tag-field-5", "2001").unwrap();

    app.type_text("id:search", "neon").unwrap();
    app.wait_for("text:needle neon").unwrap();
    app.wait_for_gone("text:Paper Heart", Duration::from_secs(2))
        .expect("the Library listing filters to the matching album rows");
    app.wait_for("text:Neon One").unwrap();
    assert_eq!(
        app.screen().count("id:tag-discard-band").unwrap_or(0),
        0,
        "typing in search on the landed Library listing never asks to discard the tag draft"
    );
    app.wait_for("id:tag-editor")
        .expect("the open tag edit stays as Properties content");

    app.press_key("ctrl+k").unwrap();
    assert_eq!(
        app.screen().count("id:tag-discard-band").unwrap_or(0),
        0,
        "Ctrl+K keeps the same landed-listing path without a discard band"
    );
    app.wait_for("text:Neon One").unwrap();
}

// --- Fidelity coverage in Settings ----------------------------------------

/// The in-memory Fidelity store the coverage probe reads: one coverage value
/// and a shared generation, so a probe button can model a committed fidelity
/// batch or a Library mutation moving the generation independently.
#[derive(Clone, Default)]
struct CoverageFidelityStore {
    coverage: Arc<Mutex<FidelityCoverage>>,
    generation: StoreGeneration,
}

impl CoverageFidelityStore {
    fn set_coverage(&self, coverage: FidelityCoverage) {
        *self.coverage.lock_or_recover() = coverage;
    }

    fn revision(&self) -> u64 {
        self.generation.current()
    }
}

impl FidelityStore for CoverageFidelityStore {
    fn upsert_fidelity_batch(&self, rows: &[TrackFidelity]) -> Result<(), StoreError> {
        if !rows.is_empty() {
            self.generation.bump();
        }
        Ok(())
    }

    fn track_fidelity(&self, _id: &TrackId) -> Result<Option<TrackFidelity>, StoreError> {
        Ok(None)
    }

    fn fidelity_coverage(&self, _analysis_version: u32) -> Result<FidelityCoverage, StoreError> {
        Ok(*self.coverage.lock_or_recover())
    }

    fn fidelity_stamps(
        &self,
        _analysis_version: u32,
    ) -> Result<HashMap<TrackId, FidelityStamp>, StoreError> {
        Ok(HashMap::new())
    }

    fn flagged_rows(&self, _analysis_version: u32) -> Result<Vec<FlaggedTrack>, StoreError> {
        Ok(Vec::new())
    }

    fn fidelity_generation(&self) -> StoreGeneration {
        self.generation.clone()
    }
}

/// The Flagged Tracks pane's Fidelity pass card over a mock runtime whose
/// coverage and generations the probe buttons move.
#[component]
fn FidelityCoverageProbeApp() -> impl IntoElement {
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), Vec::new());
    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

    let library = Arc::new(Mutex::new(
        riff_backend::app::state::LibrarySession::default(),
    ));
    let settings_store = MockSettingsStore::default();
    let preferences = Preferences::hydrate(
        &playback,
        &library,
        &settings_store,
        &ChannelTransport::new(unbounded().0),
    );
    let query = MockLibraryQueryStore::default();
    let library_generation = query.generation.clone();
    let fidelity_store = CoverageFidelityStore::default();
    let fidelity_generation = fidelity_store.generation.clone();
    let views = SessionViews::new(
        Box::new(query),
        Box::new(MockPlaylistStore::default()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(fidelity_store.clone()),
    );

    let runtime = mock_runtime(MockRuntime {
        playback,
        library,
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        settings: Box::new(settings_store),
        session_views: views,
        tag_edits: Box::new(FakeTagEdits::new()),
        ..Default::default()
    });

    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());
    let fidelity_button = fidelity_store.clone();
    let library_button = fidelity_store;
    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_shell::install(
            model,
            riff_gui::composition::surfaces(),
        ))
        .child(
            button()
                .test_id("probe-fidelity-coverage")
                .on_press(move || {
                    fidelity_button.set_coverage(FidelityCoverage {
                        total: 1_250,
                        ready: 1_200,
                        silent: 4,
                        failed: 3,
                        flagged: 3,
                        unanalyzed: 43,
                    });
                    fidelity_generation.bump();
                    state.fidelity_revision.set(fidelity_button.revision());
                })
                .child(text("fidelity coverage")),
        )
        .child(
            button()
                .test_id("probe-library-coverage")
                .on_press(move || {
                    library_button.set_coverage(FidelityCoverage {
                        total: 1_251,
                        ready: 1_200,
                        silent: 4,
                        failed: 3,
                        flagged: 3,
                        unanalyzed: 44,
                    });
                    library_generation.bump();
                    state.library_revision.set(library_generation.current());
                })
                .child(text("library coverage")),
        )
}

fn coverage_probe_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<FidelityCoverageProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(1600.0));
    config
}

fn wait_for_coverage(app: &mut Headless, expected: &str) {
    let expected = expected.to_owned();
    let what = format!("the Fidelity coverage line reads {expected:?}");
    app.wait_until(&what, Duration::from_secs(5), move |screen| {
        id_text(screen, "id:flagged-fidelity-coverage").unwrap_or_default() == expected
    })
    .unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn fidelity_pass_card_shows_the_description_and_refreshes_its_coverage() {
    let mut app = Headless::start(coverage_probe_desktop()).unwrap();
    app.wait_for("id:rail-tab-flagged-tracks").unwrap();
    app.press("id:rail-tab-flagged-tracks").unwrap();
    app.wait_for("id:flagged-pane").unwrap();
    app.wait_for("id:flagged-fidelity").unwrap();
    app.wait_for(
        "text:/Measure the library's audio and record what it contains\\. \
         Never changes your files\\./",
    )
    .expect("the Fidelity pass description is shown");

    wait_for_coverage(
        &mut app,
        "0 flagged \u{b7} 0 analyzed \u{b7} 0 failed \u{b7} 0 not analyzed",
    );

    app.press("id:probe-fidelity-coverage").unwrap();
    wait_for_coverage(
        &mut app,
        "3 flagged \u{b7} 1,204 analyzed \u{b7} 3 failed \u{b7} 43 not analyzed",
    );

    app.press("id:probe-library-coverage").unwrap();
    wait_for_coverage(
        &mut app,
        "3 flagged \u{b7} 1,204 analyzed \u{b7} 3 failed \u{b7} 44 not analyzed",
    );
}

/// The Flagged Tracks Fidelity pass card over a mock runtime whose Fidelity
/// service answers scripted progress and outcomes.
#[component]
fn FidelityPassProbeApp() -> impl IntoElement {
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), Vec::new());
    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

    let library = Arc::new(Mutex::new(
        riff_backend::app::state::LibrarySession::default(),
    ));
    let shared_row: Arc<Mutex<riff_backend::app::store::Settings>> =
        Arc::new(Mutex::new(Default::default()));
    let shared_calls: Arc<Mutex<Vec<SettingsCall>>> = Arc::new(Mutex::new(Vec::new()));
    let shared_row_read = Arc::clone(&shared_row);
    let shared_row_read_deep = Arc::clone(&shared_row);
    let shared_calls_read = Arc::clone(&shared_calls);
    let shared_calls_clear = Arc::clone(&shared_calls);
    let settings_store = MockSettingsStore {
        shared_calls: Some(shared_calls),
        shared_state: Some(shared_row),
        ..MockSettingsStore::default()
    };
    let preferences = Preferences::hydrate(
        &playback,
        &library,
        &settings_store,
        &ChannelTransport::new(unbounded().0),
    );
    let views = SessionViews::new(
        Box::new(MockLibraryQueryStore::default()),
        Box::new(MockPlaylistStore::default()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );
    let fidelity = RecordingFidelity::default();
    let runtime = mock_runtime(MockRuntime {
        playback,
        library,
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        settings: Box::new(settings_store),
        session_views: views,
        tag_edits: Box::new(FakeTagEdits::new()),
        fidelity: Arc::new(fidelity.clone()),
        ..Default::default()
    });

    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());
    let log = signal(String::new());
    let progress_fidelity = fidelity.clone();
    let running_fidelity = fidelity.clone();
    let idle_fidelity = fidelity.clone();
    let fresh_fidelity = fidelity.clone();
    let success_fidelity = fidelity.clone();
    let failed_fidelity = fidelity.clone();
    let cancelled_fidelity = fidelity.clone();
    let submitted_fidelity = fidelity.clone();
    let submitted_deep_fidelity = fidelity.clone();
    let cancel_fidelity = fidelity;
    let submitted_line = log;
    let submitted_deep_line = log;
    let cancel_line = log;
    let settings_line = log;
    let deep_settings_line = log;
    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_shell::install(
            model,
            riff_gui::composition::surfaces(),
        ))
        .child(
            button()
                .test_id("probe-fidelity-progress")
                .on_press(move || progress_fidelity.serve_progress(3, 10))
                .child(text("progress")),
        )
        .child(
            button()
                .test_id("probe-fidelity-running")
                .on_press(move || {
                    running_fidelity.serve_progress(2, 10);
                    running_fidelity.set_running(true);
                })
                .child(text("running")),
        )
        .child(
            button()
                .test_id("probe-fidelity-idle")
                .on_press(move || {
                    idle_fidelity.serve_progress(4, 10);
                    idle_fidelity.set_running(false);
                })
                .child(text("idle")),
        )
        .child(
            button()
                .test_id("probe-fidelity-fresh")
                .on_press(move || {
                    fresh_fidelity.serve_library_report(
                        riff_backend::app::fidelity_pass::FidelityReport {
                            skipped: 5,
                            ..Default::default()
                        },
                    );
                })
                .child(text("fresh")),
        )
        .child(
            button()
                .test_id("probe-fidelity-success")
                .on_press(move || {
                    success_fidelity.serve_library_report(
                        riff_backend::app::fidelity_pass::FidelityReport {
                            analyzed: 4,
                            skipped: 2,
                            ..Default::default()
                        },
                    );
                })
                .child(text("success")),
        )
        .child(
            button()
                .test_id("probe-fidelity-failed")
                .on_press(move || {
                    failed_fidelity.serve_library_report(
                        riff_backend::app::fidelity_pass::FidelityReport {
                            analyzed: 1,
                            failed: 1,
                            first_failure: Some("decode failed".to_owned()),
                            ..Default::default()
                        },
                    );
                })
                .child(text("failed")),
        )
        .child(
            button()
                .test_id("probe-fidelity-cancelled")
                .on_press(move || {
                    cancelled_fidelity.serve_library_report(
                        riff_backend::app::fidelity_pass::FidelityReport {
                            analyzed: 2,
                            cancelled: true,
                            ..Default::default()
                        },
                    );
                })
                .child(text("cancelled")),
        )
        .child(
            button()
                .test_id("probe-read-fidelity-submitted")
                .on_press(move || {
                    let entries = submitted_fidelity.submitted.lock_or_recover().clone();
                    let line = entries
                        .iter()
                        .map(|command| match command {
                            riff_backend::app::fidelity_pass::FidelityCommand::Track(id) => {
                                format!("track {}", id.0)
                            }
                            riff_backend::app::fidelity_pass::FidelityCommand::LibraryWide {
                                force,
                                deep_verify: _,
                            } => format!("library-wide force={force}"),
                        })
                        .collect::<Vec<_>>()
                        .join(",");
                    submitted_line.set(format!("submitted:{line}"));
                })
                .child(text("submitted")),
        )
        .child(
            button()
                .test_id("probe-read-fidelity-submitted-deep")
                .on_press(move || {
                    let entries = submitted_deep_fidelity.submitted.lock_or_recover().clone();
                    let line = entries
                        .iter()
                        .map(|command| match command {
                            riff_backend::app::fidelity_pass::FidelityCommand::Track(id) => {
                                format!("track {}", id.0)
                            }
                            riff_backend::app::fidelity_pass::FidelityCommand::LibraryWide {
                                force,
                                deep_verify,
                            } => format!("library-wide force={force} deep={deep_verify}"),
                        })
                        .collect::<Vec<_>>()
                        .join(",");
                    submitted_deep_line.set(format!("submitted-deep:{line}"));
                })
                .child(text("submitted deep")),
        )
        .child(
            button()
                .test_id("probe-read-fidelity-deep-settings")
                .on_press(move || {
                    let deep = shared_row_read_deep
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .scalars
                        .fidelity_deep_verify;
                    deep_settings_line.set(format!("deep-settings:{deep}"));
                })
                .child(text("read deep settings")),
        )
        .child(
            button()
                .test_id("probe-read-fidelity-cancel")
                .on_press(move || {
                    cancel_line.set(format!("cancelled:{}", cancel_fidelity.cancel_calls()));
                })
                .child(text("cancel count")),
        )
        .child(
            button()
                .test_id("probe-clear-settings-calls")
                .on_press(move || {
                    shared_calls_clear
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clear();
                })
                .child(text("clear calls")),
        )
        .child(
            button()
                .test_id("probe-read-fidelity-settings")
                .on_press(move || {
                    let calls = shared_calls_read
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .len();
                    let after_scan = shared_row_read
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .scalars
                        .fidelity_pass_after_scan;
                    settings_line.set(format!("settings:calls={calls},after-scan={after_scan}"));
                })
                .child(text("read settings")),
        )
        .child(
            text(move || log.get())
                .test_id("fidelity-probe-log")
                .role_label(),
        )
}

fn fidelity_pass_probe_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<FidelityPassProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(2000.0));
    config
}

fn start_fidelity_pass_probe() -> Headless {
    let mut app = Headless::start(fidelity_pass_probe_desktop()).unwrap();
    app.wait_for("id:rail-tab-flagged-tracks").unwrap();
    app.press("id:rail-tab-flagged-tracks").unwrap();
    app.wait_for("id:flagged-pane").unwrap();
    app.wait_for("id:flagged-fidelity").unwrap();
    app
}

fn wait_fidelity_card_text(app: &mut Headless, test_id: &str, expected: &str) {
    let selector = format!("id:{test_id}");
    let expected = expected.to_owned();
    let what = format!("{selector} reads {expected:?}");
    app.wait_until(&what, Duration::from_secs(5), move |screen| {
        id_text(screen, &selector).unwrap_or_default() == expected
    })
    .unwrap_or_else(|error| panic!("{error}"));
}

fn wait_probe_log(app: &mut Headless, expected: &str) {
    let expected = expected.to_owned();
    let what = format!("the fidelity probe log reads {expected:?}");
    app.wait_until(&what, Duration::from_secs(5), move |screen| {
        id_text(screen, "id:fidelity-probe-log").unwrap_or_default() == expected
    })
    .unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn fidelity_pass_settings_live_in_settings_and_run_controls_in_the_flagged_pane() {
    let mut app = start_fidelity_pass_probe();
    // Settle the shell's own window-frame commit, then clear the call log so
    // the preference assertions below observe only the toggle under test.
    app.press("id:probe-read-fidelity-settings").unwrap();
    app.press("id:probe-read-fidelity-settings").unwrap();
    app.press("id:probe-clear-settings-calls").unwrap();

    // The Flagged Tracks pane carries the pass's run controls, not its
    // settings.
    app.wait_for("text:/Fidelity pass/").unwrap();
    app.wait_for("text:/Measure the library's audio/").unwrap();
    app.wait_for("id:flagged-fidelity-start").unwrap();
    assert_eq!(
        app.screen()
            .count("id:flagged-fidelity-cancel")
            .unwrap_or(0),
        0,
        "Cancel never renders while the pass is idle"
    );
    assert_eq!(
        app.screen()
            .count("id:flagged-fidelity-after-scan")
            .unwrap_or(0),
        0,
        "the after-scan setting lives in Settings"
    );
    assert_eq!(
        app.screen().count("id:flagged-fidelity-force").unwrap_or(0),
        0,
        "the force setting lives in Settings"
    );

    app.press("id:flagged-fidelity-start").unwrap();
    app.press("id:probe-read-fidelity-submitted").unwrap();
    wait_probe_log(&mut app, "submitted:library-wide force=false");

    // Settings → Advanced owns both Fidelity pass settings.
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-page-advanced").unwrap();
    app.press("id:settings-page-advanced").unwrap();
    app.wait_for("id:settings-advanced").unwrap();
    app.wait_for("id:settings-advanced-fidelity").unwrap();
    app.wait_for("text:/Analyze after every scan/").unwrap();
    app.wait_for("text:/Start a library-wide pass after a completed scan\\./")
        .unwrap();
    app.wait_for("text:/Re-analyze analyzed tracks/").unwrap();
    app.wait_for("text:/Ignore stored passports and analyze everything again\\./")
        .unwrap();
    app.press("id:probe-read-fidelity-settings").unwrap();
    app.press("id:probe-read-fidelity-settings").unwrap();
    app.press("id:probe-clear-settings-calls").unwrap();
    app.press("id:probe-read-fidelity-settings").unwrap();
    app.press("id:probe-read-fidelity-settings").unwrap();
    wait_probe_log(&mut app, "settings:calls=0,after-scan=false");

    // The persisted toggle hydrates off, flips the session preference, and
    // lands in the scalar row through the frame-end diff commit.
    app.press("id:settings-fidelity-after-scan-toggle").unwrap();
    app.press("id:probe-read-fidelity-settings").unwrap();
    app.press("id:probe-read-fidelity-settings").unwrap();
    wait_probe_log(&mut app, "settings:calls=1,after-scan=true");

    app.press("id:settings-fidelity-after-scan-toggle").unwrap();
    app.press("id:probe-read-fidelity-settings").unwrap();
    app.press("id:probe-read-fidelity-settings").unwrap();
    wait_probe_log(&mut app, "settings:calls=2,after-scan=false");

    // Force is session-only: toggling it writes no settings scalar.
    app.press("id:probe-clear-settings-calls").unwrap();
    app.press("id:settings-fidelity-force-toggle").unwrap();
    app.press("id:probe-read-fidelity-settings").unwrap();
    app.press("id:probe-read-fidelity-settings").unwrap();
    wait_probe_log(&mut app, "settings:calls=0,after-scan=false");

    // The Flagged Tracks Start action consumes the setting chosen in
    // Settings.
    app.press("id:rail-tab-flagged-tracks").unwrap();
    app.wait_for("id:flagged-fidelity-start").unwrap();
    app.press("id:flagged-fidelity-start").unwrap();
    app.press("id:probe-read-fidelity-submitted").unwrap();
    wait_probe_log(
        &mut app,
        "submitted:library-wide force=false,library-wide force=true",
    );

    app.press("id:probe-fidelity-running").unwrap();
    app.wait_for("id:flagged-fidelity-cancel").unwrap();
    assert!(
        !app.screen()
            .matches("id:flagged-fidelity-start")
            .unwrap_or(false),
        "Start yields to Cancel while the pass is running"
    );
    app.press("id:flagged-fidelity-cancel").unwrap();
    app.press("id:probe-read-fidelity-cancel").unwrap();
    wait_probe_log(&mut app, "cancelled:1");

    app.press("id:probe-fidelity-idle").unwrap();
    app.wait_for("id:flagged-fidelity-start").unwrap();
    assert!(
        !app.screen()
            .matches("id:flagged-fidelity-cancel")
            .unwrap_or(false),
        "Cancel yields back to Start once the pass is idle"
    );
}

/// The deep lossless verification toggle lives in Settings → Advanced's
/// Fidelity pass card, persists through the scalar row, and the Flagged
/// Tracks Start action reads it at submit time.
#[test]
fn deep_verify_toggle_persists_and_the_start_action_submits_the_deep_phase() {
    let mut app = start_fidelity_pass_probe();
    app.press("id:probe-read-fidelity-deep-settings").unwrap();
    app.press("id:probe-read-fidelity-deep-settings").unwrap();
    app.press("id:probe-clear-settings-calls").unwrap();
    wait_probe_log(&mut app, "deep-settings:false");

    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-page-advanced").unwrap();
    app.press("id:settings-page-advanced").unwrap();
    app.wait_for("id:settings-advanced-fidelity").unwrap();
    app.wait_for("text:/^Deep lossless verification$/")
        .expect("the deep verify toggle label shows, without the library name");
    app.wait_for("text:/about 2\u{2013}4 seconds per audio minute/")
        .expect("the deep verify detail gives the approximate cost");

    let toggle = "id:settings-fidelity-deep-verify-toggle";
    assert_eq!(
        app.screen().accessibility_state(toggle).unwrap().checked,
        Some(Checked::False),
        "the deep verify switch opens off"
    );

    app.press(toggle).unwrap();
    app.wait_until(
        "the deep verify switch flips on",
        Duration::from_secs(2),
        |screen| screen.accessibility_state(toggle).unwrap().checked == Some(Checked::True),
    )
    .expect("the switch flips on");
    app.press("id:probe-read-fidelity-deep-settings").unwrap();
    app.press("id:probe-read-fidelity-deep-settings").unwrap();
    wait_probe_log(&mut app, "deep-settings:true");

    // The Flagged Tracks Start action reads the preference at submit time.
    app.press("id:rail-tab-flagged-tracks").unwrap();
    app.wait_for("id:flagged-fidelity-start").unwrap();
    app.press("id:flagged-fidelity-start").unwrap();
    app.press("id:probe-read-fidelity-submitted-deep").unwrap();
    wait_probe_log(
        &mut app,
        "submitted-deep:library-wide force=false deep=true",
    );

    // Turning the toggle off stops new deep scans: the next Start submits
    // without the deep phase.
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("id:settings-advanced-fidelity").unwrap();
    app.press(toggle).unwrap();
    app.press("id:probe-read-fidelity-deep-settings").unwrap();
    app.press("id:probe-read-fidelity-deep-settings").unwrap();
    wait_probe_log(&mut app, "deep-settings:false");

    app.press("id:rail-tab-flagged-tracks").unwrap();
    app.wait_for("id:flagged-fidelity-start").unwrap();
    app.press("id:flagged-fidelity-start").unwrap();
    app.press("id:probe-read-fidelity-submitted-deep").unwrap();
    wait_probe_log(
        &mut app,
        "submitted-deep:library-wide force=false deep=true,library-wide force=false deep=false",
    );
}

#[test]
fn fidelity_pass_card_shows_progress_running_status_toasts_and_quiet_fresh_report() {
    let mut app = start_fidelity_pass_probe();

    app.press("id:probe-fidelity-progress").unwrap();
    wait_fidelity_card_text(&mut app, "flagged-fidelity-progress", "3/10");

    app.press("id:probe-fidelity-running").unwrap();
    app.wait_for("id:flagged-fidelity >> text:Running")
        .expect("Running shows while the service is running");
    app.wait_for("id:flagged-fidelity-cancel").unwrap();
    assert!(
        !app.screen()
            .matches("id:flagged-fidelity-start")
            .unwrap_or(false),
        "Start yields to Cancel while the pass is running"
    );
    wait_fidelity_card_text(&mut app, "flagged-fidelity-progress", "2/10");
    app.press("id:probe-fidelity-idle").unwrap();
    app.wait_for_gone(
        "id:flagged-fidelity >> text:Running",
        Duration::from_secs(2),
    )
    .expect("Running clears when the service is idle");
    app.wait_for("id:flagged-fidelity-start").unwrap();
    assert!(
        !app.screen()
            .matches("id:flagged-fidelity-cancel")
            .unwrap_or(false),
        "Cancel yields back to Start once the pass is idle"
    );

    // A fresh-only pass updates the status line and raises no toast.
    app.press("id:probe-fidelity-fresh").unwrap();
    wait_fidelity_card_text(
        &mut app,
        "flagged-fidelity-status",
        "Fidelity pass: analyzed 0, skipped 5, failed 0",
    );
    assert_eq!(
        app.screen().count("id:toast-card").unwrap_or(0),
        0,
        "a fresh-only pass raises no toast"
    );

    // The settled line stays until the next pass settles, even as progress moves.
    app.press("id:probe-fidelity-progress").unwrap();
    wait_fidelity_card_text(&mut app, "flagged-fidelity-progress", "3/10");
    assert_eq!(
        text_of(&app, "id:flagged-fidelity-status"),
        "Fidelity pass: analyzed 0, skipped 5, failed 0"
    );

    app.press("id:probe-fidelity-success").unwrap();
    wait_fidelity_card_text(
        &mut app,
        "flagged-fidelity-status",
        "Fidelity pass: analyzed 4, skipped 2, failed 0",
    );
    app.wait_for("label:Success, Fidelity pass complete, 4 analyzed, 0 failed")
        .expect("a success toast carries the counts");

    app.press("id:probe-fidelity-failed").unwrap();
    wait_fidelity_card_text(
        &mut app,
        "flagged-fidelity-status",
        "Fidelity pass: analyzed 1, skipped 0, failed 1: decode failed",
    );
    app.wait_for("label:Warning, Fidelity pass complete, 1 analyzed, 1 failed")
        .expect("a failed pass raises a warning toast");

    app.press("id:probe-fidelity-cancelled").unwrap();
    wait_fidelity_card_text(
        &mut app,
        "flagged-fidelity-status",
        "Fidelity pass: analyzed 2, skipped 0, failed 0 (cancelled)",
    );
    app.wait_for("label:Warning, Fidelity pass complete, 2 analyzed, 0 failed")
        .expect("a cancelled pass raises a warning toast");
}

/// The after-scan trigger probe: scan outcomes queued through the mock scan
/// front end, the Fidelity service recording every submission, and the
/// library session's after-scan preference under probe control.
#[component]
fn FidelityAfterScanProbeApp() -> impl IntoElement {
    let playback = Arc::new(Mutex::new(PlaybackSession::default()));
    let (cmd_tx, cmd_rx) = unbounded::<PlaybackCommand>();
    spawn_command_applier(cmd_rx, Arc::clone(&playback), Vec::new());
    let backend_events = Arc::new(Mutex::new(BackendEvents::default()));
    let (_change_tx, _notice_tx) = crate::subscribe_backend_events(&backend_events);

    let library = Arc::new(Mutex::new(
        riff_backend::app::state::LibrarySession::default(),
    ));
    let pref_on = Arc::clone(&library);
    let pref_off = Arc::clone(&library);
    let deep_on = Arc::clone(&library);
    let deep_off = Arc::clone(&library);
    let settings_store = MockSettingsStore::default();
    let preferences = Preferences::hydrate(
        &playback,
        &library,
        &settings_store,
        &ChannelTransport::new(unbounded().0),
    );
    let views = SessionViews::new(
        Box::new(MockLibraryQueryStore::default()),
        Box::new(MockPlaylistStore::default()),
        Box::new(riff_persistence::test_support::StubFingerprintQueryStore::empty()),
        Box::new(riff_persistence::test_support::StubFidelityStore::empty()),
    );
    let scans = MockScans::default();
    let scan_progress = scans.clone();
    let scan_complete = scans.clone();
    let scan_complete_manual = scans.clone();
    let scan_complete_again = scans.clone();
    let scan_failed = scans.clone();
    let fidelity = RecordingFidelity::default();
    let running_on = fidelity.clone();
    let running_off = fidelity.clone();
    let fresh_fidelity = fidelity.clone();
    let deep_fidelity = fidelity.clone();
    let submitted_fidelity = fidelity.clone();
    let submitted_deep_fidelity = fidelity.clone();
    let runtime = mock_runtime(MockRuntime {
        playback,
        library,
        backend_events,
        ui_transport: Box::new(ChannelTransport::new(cmd_tx)),
        preferences,
        scans: Box::new(scans),
        settings: Box::new(settings_store),
        session_views: views,
        tag_edits: Box::new(FakeTagEdits::new()),
        fidelity: Arc::new(fidelity),
        ..Default::default()
    });

    let model = stored(UiModel::new(runtime, None));
    install(model);
    let state = model.with(|m| m.signals());
    let log = signal(String::new());
    let submitted_line = log;
    let submitted_deep_line = log;
    view()
        .flex_1()
        .flex_col()
        .child(riff_gui_shell::install(
            model,
            riff_gui::composition::surfaces(),
        ))
        .child(
            button()
                .test_id("probe-after-scan-on")
                .on_press(move || {
                    pref_on.lock_or_recover().fidelity_prefs.analyze_after_scan = true;
                })
                .child(text("after-scan on")),
        )
        .child(
            button()
                .test_id("probe-after-scan-off")
                .on_press(move || {
                    pref_off.lock_or_recover().fidelity_prefs.analyze_after_scan = false;
                })
                .child(text("after-scan off")),
        )
        .child(
            button()
                .test_id("probe-deep-on")
                .on_press(move || {
                    deep_on.lock_or_recover().fidelity_prefs.deep_verify = true;
                })
                .child(text("deep on")),
        )
        .child(
            button()
                .test_id("probe-deep-off")
                .on_press(move || {
                    deep_off.lock_or_recover().fidelity_prefs.deep_verify = false;
                })
                .child(text("deep off")),
        )
        .child(
            button()
                .test_id("probe-scan-progress")
                .on_press(move || {
                    scan_progress.queue(riff_backend::app::ScanOutcome::Progress {
                        path: std::path::PathBuf::from("/music"),
                        files_found: 42,
                    });
                })
                .child(text("scan progress")),
        )
        .child(
            button()
                .test_id("probe-scan-complete")
                .on_press(move || {
                    scan_complete.queue(riff_backend::app::ScanOutcome::Complete {
                        path: std::path::PathBuf::from("/music"),
                        total_files: 1_234,
                        trigger: riff_backend::app::ScanTrigger::Automatic,
                    });
                })
                .child(text("scan complete")),
        )
        .child(
            button()
                .test_id("probe-scan-complete-manual")
                .on_press(move || {
                    scan_complete_manual.queue(riff_backend::app::ScanOutcome::Complete {
                        path: std::path::PathBuf::from("/music"),
                        total_files: 111,
                        trigger: riff_backend::app::ScanTrigger::Manual,
                    });
                })
                .child(text("manual scan complete")),
        )
        .child(
            button()
                .test_id("probe-scan-complete-again")
                .on_press(move || {
                    scan_complete_again.queue(riff_backend::app::ScanOutcome::Complete {
                        path: std::path::PathBuf::from("/music"),
                        total_files: 222,
                        trigger: riff_backend::app::ScanTrigger::Automatic,
                    });
                })
                .child(text("scan complete again")),
        )
        .child(
            button()
                .test_id("probe-scan-failed")
                .on_press(move || {
                    scan_failed.queue(riff_backend::app::ScanOutcome::Failed {
                        path: std::path::PathBuf::from("/music"),
                        reason: "disk unavailable".to_owned(),
                        trigger: riff_backend::app::ScanTrigger::Automatic,
                    });
                })
                .child(text("scan failed")),
        )
        .child(
            button()
                .test_id("probe-fidelity-running")
                .on_press(move || running_on.set_running(true))
                .child(text("fidelity running")),
        )
        .child(
            button()
                .test_id("probe-fidelity-idle")
                .on_press(move || running_off.set_running(false))
                .child(text("fidelity idle")),
        )
        .child(
            button()
                .test_id("probe-fidelity-fresh")
                .on_press(move || {
                    fresh_fidelity.serve_library_report(
                        riff_backend::app::fidelity_pass::FidelityReport {
                            skipped: 5,
                            ..Default::default()
                        },
                    );
                })
                .child(text("fresh report")),
        )
        .child(
            button()
                .test_id("probe-fidelity-deep")
                .on_press(move || {
                    deep_fidelity.serve_library_report(
                        riff_backend::app::fidelity_pass::FidelityReport {
                            analyzed: 2,
                            skipped: 1,
                            failed: 0,
                            deep_analyzed: 3,
                            deep_skipped: 4,
                            deep_failed: 1,
                            ..Default::default()
                        },
                    );
                })
                .child(text("deep report")),
        )
        .child(
            button()
                .test_id("probe-read-fidelity-submitted")
                .on_press(move || {
                    let entries = submitted_fidelity.submitted.lock_or_recover().clone();
                    let line = entries
                        .iter()
                        .map(|command| match command {
                            riff_backend::app::fidelity_pass::FidelityCommand::Track(id) => {
                                format!("track {}", id.0)
                            }
                            riff_backend::app::fidelity_pass::FidelityCommand::LibraryWide {
                                force,
                                deep_verify: _,
                            } => format!("library-wide force={force}"),
                        })
                        .collect::<Vec<_>>()
                        .join(",");
                    submitted_line.set(format!("submitted:{line}"));
                })
                .child(text("read submitted")),
        )
        .child(
            button()
                .test_id("probe-read-fidelity-submitted-deep")
                .on_press(move || {
                    let entries = submitted_deep_fidelity.submitted.lock_or_recover().clone();
                    let line = entries
                        .iter()
                        .map(|command| match command {
                            riff_backend::app::fidelity_pass::FidelityCommand::Track(id) => {
                                format!("track {}", id.0)
                            }
                            riff_backend::app::fidelity_pass::FidelityCommand::LibraryWide {
                                force,
                                deep_verify,
                            } => format!("library-wide force={force} deep={deep_verify}"),
                        })
                        .collect::<Vec<_>>()
                        .join(",");
                    submitted_deep_line.set(format!("submitted-deep:{line}"));
                })
                .child(text("read submitted deep")),
        )
        .child(
            text(move || log.get())
                .test_id("fidelity-after-scan-log")
                .role_label(),
        )
        .child(
            text(move || state.fidelity_status.get().unwrap_or_default())
                .test_id("fidelity-after-scan-status")
                .role_label(),
        )
}

fn fidelity_after_scan_probe_desktop() -> EngineConfig {
    let mut config = EngineConfig::new(crate::windowed_root::<FidelityAfterScanProbeApp>());
    config.environment.os = nsh_core::platform::Os::Windows;
    config.viewport = size(px(1280.0), px(1600.0));
    config
}

fn start_fidelity_after_scan_probe() -> Headless {
    let mut app = Headless::start(fidelity_after_scan_probe_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();
    app
}

fn wait_after_scan_log(app: &mut Headless, expected: &str) {
    let expected = expected.to_owned();
    let what = format!("the after-scan probe log reads {expected:?}");
    app.wait_until(&what, Duration::from_secs(5), move |screen| {
        id_text(screen, "id:fidelity-after-scan-log").unwrap_or_default() == expected
    })
    .unwrap_or_else(|error| panic!("{error}"));
}

fn wait_after_scan_status(app: &mut Headless, expected: &str) {
    let expected = expected.to_owned();
    let what = format!("the after-scan probe status reads {expected:?}");
    app.wait_until(&what, Duration::from_secs(5), move |screen| {
        id_text(screen, "id:fidelity-after-scan-status").unwrap_or_default() == expected
    })
    .unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn after_scan_preference_on_starts_a_pass_only_after_a_completed_scan() {
    let mut app = start_fidelity_after_scan_probe();
    app.press("id:probe-after-scan-on").unwrap();

    // Progress and failure never start a pass, even with the preference on.
    app.press("id:probe-scan-progress").unwrap();
    app.press("id:probe-scan-failed").unwrap();
    app.wait_for("label:Error, Scan failed, disk unavailable")
        .expect("the failed scan settles its error toast");
    app.press("id:probe-read-fidelity-submitted").unwrap();
    app.press("id:probe-read-fidelity-submitted").unwrap();
    wait_after_scan_log(&mut app, "submitted:");

    // A completed scan starts one library-wide pass, never forced.
    app.press("id:probe-scan-complete").unwrap();
    app.wait_for("label:Success, Scan complete, 1234 tracks in /music")
        .expect("the completed scan settles its success toast");
    app.press("id:probe-read-fidelity-submitted").unwrap();
    app.press("id:probe-read-fidelity-submitted").unwrap();
    wait_after_scan_log(&mut app, "submitted:library-wide force=false");
}

#[test]
fn after_scan_preference_off_never_starts_a_pass() {
    let mut app = start_fidelity_after_scan_probe();

    app.press("id:probe-scan-complete").unwrap();
    app.wait_for("label:Success, Scan complete, 1234 tracks in /music")
        .expect("the completed scan settles its success toast");
    app.press("id:probe-read-fidelity-submitted").unwrap();
    app.press("id:probe-read-fidelity-submitted").unwrap();
    wait_after_scan_log(&mut app, "submitted:");

    // Progress and failure stay quiet with the preference off as well.
    app.press("id:probe-scan-progress").unwrap();
    app.press("id:probe-scan-failed").unwrap();
    app.wait_for("label:Error, Scan failed, disk unavailable")
        .expect("the failed scan settles its error toast");
    app.press("id:probe-read-fidelity-submitted").unwrap();
    app.press("id:probe-read-fidelity-submitted").unwrap();
    wait_after_scan_log(&mut app, "submitted:");
}

/// The after-scan submission reads the deep verify preference at submit
/// time: with it on the completed scan submits a pass with the deep phase,
/// and with it off the pass carries no deep phase.
#[test]
fn after_scan_submission_includes_the_deep_phase_when_the_preference_is_on() {
    let mut app = start_fidelity_after_scan_probe();
    app.press("id:probe-after-scan-on").unwrap();
    app.press("id:probe-deep-on").unwrap();

    app.press("id:probe-scan-complete").unwrap();
    app.wait_for("label:Success, Scan complete, 1234 tracks in /music")
        .expect("the completed scan settles its success toast");
    app.press("id:probe-read-fidelity-submitted-deep").unwrap();
    app.press("id:probe-read-fidelity-submitted-deep").unwrap();
    wait_after_scan_log(
        &mut app,
        "submitted-deep:library-wide force=false deep=true",
    );

    // Turning the deep preference off applies to the next pass only.
    app.press("id:probe-deep-off").unwrap();
    app.press("id:probe-scan-complete-again").unwrap();
    app.wait_for("label:Success, Scan complete, 222 tracks in /music")
        .expect("the second completed scan settles");
    app.press("id:probe-read-fidelity-submitted-deep").unwrap();
    app.press("id:probe-read-fidelity-submitted-deep").unwrap();
    wait_after_scan_log(
        &mut app,
        "submitted-deep:library-wide force=false deep=true,library-wide force=false deep=false",
    );
}

#[test]
fn after_scan_does_not_start_a_second_pass_while_one_is_running() {
    let mut app = start_fidelity_after_scan_probe();
    app.press("id:probe-after-scan-on").unwrap();
    app.press("id:probe-scan-complete").unwrap();
    app.wait_for("label:Success, Scan complete, 1234 tracks in /music")
        .expect("the first completed scan settles");
    app.press("id:probe-read-fidelity-submitted").unwrap();
    app.press("id:probe-read-fidelity-submitted").unwrap();
    wait_after_scan_log(&mut app, "submitted:library-wide force=false");

    app.press("id:probe-fidelity-running").unwrap();
    app.press("id:probe-scan-complete-again").unwrap();
    app.wait_for("label:Success, Scan complete, 222 tracks in /music")
        .expect("the second completed scan settles");
    app.press("id:probe-read-fidelity-submitted").unwrap();
    app.press("id:probe-read-fidelity-submitted").unwrap();
    wait_after_scan_log(&mut app, "submitted:library-wide force=false");
}

#[test]
fn unchanged_rescan_automatic_pass_updates_status_and_raises_no_toast() {
    let mut app = start_fidelity_after_scan_probe();
    app.press("id:probe-after-scan-on").unwrap();

    // A manual scan success with notifications on raises no in-app toast, so
    // any toast below could only come from the automatic Fidelity pass.
    app.press("id:probe-scan-complete-manual").unwrap();
    app.press("id:probe-read-fidelity-submitted").unwrap();
    app.press("id:probe-read-fidelity-submitted").unwrap();
    wait_after_scan_log(&mut app, "submitted:library-wide force=false");
    assert_eq!(
        app.screen().count("id:toast-card").unwrap_or(0),
        0,
        "the manual scan's success went to the OS, not the toast stack"
    );

    app.press("id:probe-fidelity-fresh").unwrap();
    wait_after_scan_status(&mut app, "Fidelity pass: analyzed 0, skipped 5, failed 0");
    assert_eq!(
        app.screen().count("id:toast-card").unwrap_or(0),
        0,
        "a fresh-only automatic pass updates the status line and raises no toast"
    );
}

/// A library-wide pass that ran the deep phase settles its status line with
/// the deep analyzed/skipped/failed counts on a second line, beside the fast
/// counts.
#[test]
fn settled_library_wide_status_line_includes_the_deep_counts() {
    let mut app = start_fidelity_after_scan_probe();

    app.press("id:probe-fidelity-deep").unwrap();
    wait_after_scan_status(
        &mut app,
        "Fidelity pass: analyzed 2, skipped 1, failed 0\nDeep verification: analyzed 3, skipped 4, failed 1",
    );
}

/// The Polish desktop config: the shell probe mounted with a Polish OS
/// locale and preferred-language list, so the compiled dictionaries drive
/// every label the production shell paints.
fn polish_desktop() -> EngineConfig {
    let mut config = toast_desktop();
    let locale = nsh_core::platform::Locale::parse("pl-PL").expect("the test locale parses");
    config.environment.locale = locale;
    config.environment.locale_settings = nsh_core::platform::LocaleSettings::of(locale);
    config.environment.locale_settings.languages =
        nsh_core::platform::Languages::parse(["pl-PL"]).expect("the preferred languages parse");
    config
}

/// Wave 1's Polish surface proof: the shell, its sidebar and sort header
/// (model + components keys) and the Properties inspector render in Polish
/// while the stable test ids stay where English put them.
#[test]
fn a_polish_shell_renders_model_components_and_inspector_in_polish() {
    let mut app = Headless::start(polish_desktop()).unwrap();
    app.wait_for("id:player-bar").unwrap();

    // Model: the left rail's tab labels and the Library rows.
    app.wait_for("label:Biblioteka").unwrap();
    app.wait_for("label:Inteligentne listy").unwrap();
    app.wait_for("role:tablist[Wiersze biblioteki]").unwrap();
    app.wait_for("role:tab[Wszystkie utwory]").unwrap();
    app.wait_for("id:nav-all-tracks").unwrap();

    // Shell: the player bar's transport and shuffle controls.
    app.wait_for("label:Poprzedni utwór").unwrap();
    app.wait_for("label:Przełącz odtwarzanie losowe").unwrap();

    // Components: the sort header's order control.
    app.wait_for("id:sort-header").unwrap();
    app.wait_for("label:Sortuj utwory: Nr utworu ↑").unwrap();

    // Model + shell: Settings page rows render in Polish under stable ids.
    app.press("id:rail-tab-settings").unwrap();
    app.wait_for("role:tablist[Strony ustawień]").unwrap();
    app.wait_for("role:tab[Odtwarzanie]").unwrap();
    app.wait_for("id:settings-page-library").unwrap();

    // Shell: the shortcut sheet's title, groups and actions.
    app.press("id:shortcuts-open").unwrap();
    app.wait_for("id:shortcut-sheet").unwrap();
    app.wait_for("text:Skróty klawiszowe").unwrap();
    app.wait_for("text:Globalne").unwrap();
    app.wait_for("text:Pokaż lub ukryj Właściwości").unwrap();
    app.press_key("escape").unwrap();

    // Shell + inspector: the Properties pane's header, right rail and
    // placeholder render in Polish on the Settings stage.
    open_properties(&mut app);
    app.wait_for("role:tablist[Narzędzia prawe]").unwrap();
    app.wait_for("id:inspector-kind").unwrap();
    assert_eq!(text_of(&app, "id:inspector-kind"), "WŁAŚCIWOŚCI");
    app.wait_for("text:Wybierz utwór").unwrap();
}
